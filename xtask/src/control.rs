//! A control kernel on a VMM (spec `control-plane`, design D2 of
//! `add-control-plane`): the VMM's standard output carries the kernel's
//! console text; requests and replies go over the VM's virtio socket device
//! where it has one (change `control-over-vsock`), else over the serial
//! line, the VMM's standard input and output. `rhizo up` keeps one of these
//! behind a socket; the benchmark times requests through one; the `control`
//! test step drives `rhizo` itself against one.
//!
//! A vsock connection presents, before its frames, the secret the kernel
//! gave on the serial line (change `authenticate-control-channel`): any
//! local user may connect to a guest's vsock port on QEMU, but only this
//! process reads the VMM's standard output. The secret is kept in memory
//! only, and its line never reaches the console text.

mod busy;
mod parts;
mod ports;
mod usage;
mod volumes;

use crate::bench::{Metric, summarize};
use crate::report::Failure;
use crate::vmm::{self, Accel, Guest, RunOptions, Vmm};
use crate::{Profile, Result, arch, build_kernel, report, target_dir, workspace_root};
use rhizo_control::{
    Body, Decoder, Frame, Item, Message, Placement, Request, Run, SECRET_LEN, SECRET_LINE, State,
    VSOCK_PORT,
};
use std::io::{self as stdio, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How long a control kernel may take to boot and say hello.
pub const BOOT_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a booted control kernel's vsock may take to answer.
const VSOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// The line the chat agent (`cells/python/agent_chat.py`, change
/// `add-interactive-chat`) prints once it reads its input.
pub const CHAT_READY: &str = "\x1eready";

/// The line the chat agent prints after each answer: the time it waited
/// for the model, and the whole turn in the cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatTurn {
    pub model_ns: u64,
    pub agent_ns: u64,
}

impl ChatTurn {
    /// The turn `line` (`\x1eturn model_ns=M agent_ns=A`) reports, if it is
    /// one.
    pub fn parse(line: &str) -> Option<Self> {
        let mut fields = line.strip_prefix("\x1eturn ")?.split(' ');
        let mut field = |name: &str| {
            fields
                .next()?
                .strip_prefix(name)?
                .strip_prefix('=')?
                .parse()
                .ok()
        };
        let turn = ChatTurn {
            model_ns: field("model_ns")?,
            agent_ns: field("agent_ns")?,
        };
        fields.next().is_none().then_some(turn)
    }

    /// A turn the host timed at `total_ns`: the time outside the model,
    /// then that time's two parts, outside the agent (the control channel
    /// and waking the agent) and inside it.
    pub fn split(&self, total_ns: u64) -> [u64; 3] {
        let agent = self.agent_ns.saturating_sub(self.model_ns);
        [
            total_ns.saturating_sub(self.model_ns),
            total_ns.saturating_sub(self.agent_ns),
            agent,
        ]
    }
}

/// What the VM sent.
#[derive(Debug)]
pub enum Event {
    /// Console text.
    Text(Vec<u8>),
    /// A frame (a reply or an output event).
    Frame(Frame),
    /// A frame the host could not read.
    Bad {
        id: u32,
        error: rhizo_control::Error,
    },
    /// The vsock connection ended, but maybe not the VMM: for
    /// [`Vm::reconnect`].
    Disconnected(SyncSender<Event>),
    /// Connected again: frames for the kernel go here ([`Writer::replace`]).
    Connected(Writer),
    /// The VMM ended.
    Exited,
}

/// Most events read and not yet taken, each a frame of 1 MiB at most. Past
/// them nothing more is read: the kernel, whose own queue then fills, knows
/// that its frames wait (design D2 of `reconnect-the-server`).
const EVENTS: usize = 16;

/// Where frames go: the serial line, or the vsock stream once connected.
type Link = Box<dyn Write + Send>;

/// The secret a vsock connection presents first.
pub type Secret = [u8; SECRET_LEN];

/// Takes the kernel's secret line ([`SECRET_LINE`]) out of its console
/// text, so that the secret reaches no console log or error report. A line
/// is held back only while it may still be that line.
#[derive(Debug, Default)]
struct SecretFilter {
    /// The current line, while it may be the secret line.
    held: Vec<u8>,
    /// Whether the next byte continues a line.
    mid_line: bool,
    /// The first secret seen.
    secret: Option<Secret>,
}

impl SecretFilter {
    /// Takes a byte of console text; what is text goes to `text`.
    fn push(&mut self, byte: u8, text: &mut Vec<u8>) {
        if self.held.is_empty() && (self.mid_line || byte != SECRET_LINE.as_bytes()[0]) {
            text.push(byte);
            self.mid_line = byte != b'\n';
            return;
        }
        self.held.push(byte);
        if byte == b'\n' {
            if let Some(secret) = secret_of(&self.held) {
                self.secret.get_or_insert(secret);
                self.held.clear();
                self.mid_line = false;
                return;
            }
        } else if may_be_secret_line(&self.held) {
            return;
        }
        text.append(&mut self.held);
        self.mid_line = byte != b'\n';
    }
}

/// Whether `line` (without its end) may be the start of a secret line.
fn may_be_secret_line(line: &[u8]) -> bool {
    let prefix = SECRET_LINE.as_bytes();
    let n = line.len().min(prefix.len());
    line[..n] == prefix[..n]
        && line.len() <= prefix.len() + 2 * SECRET_LEN + 1
        && line[n..]
            .iter()
            .all(|b| b.is_ascii_hexdigit() || *b == b'\r')
}

/// The secret a whole line gives, if it is a secret line.
fn secret_of(line: &[u8]) -> Option<Secret> {
    let line = line.strip_suffix(b"\n")?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let hex = line.strip_prefix(SECRET_LINE.as_bytes())?;
    if hex.len() != 2 * SECRET_LEN {
        return None;
    }
    let mut secret = [0; SECRET_LEN];
    for (b, pair) in secret.iter_mut().zip(hex.chunks(2)) {
        *b = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(secret)
}

/// Sends frames to a VM, from any thread.
#[derive(Clone)]
pub struct Writer(Arc<Mutex<Link>>);

impl std::fmt::Debug for Writer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Writer")
    }
}

impl Writer {
    /// One that writes to `link`.
    pub fn new(link: Link) -> Self {
        Self(Arc::new(Mutex::new(link)))
    }

    fn link(&self) -> std::sync::MutexGuard<'_, Link> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends bytes (whole frames) to the kernel.
    pub fn send(&self, bytes: &[u8]) -> Result {
        self.with(|send| send(bytes))
    }

    /// Runs `f`, which may send, while nobody else sends or changes where
    /// it goes.
    pub fn with<T>(&self, f: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result) -> T) -> T {
        let mut link = self.link();
        f(&mut |bytes| {
            link.write_all(bytes)
                .and_then(|()| link.flush())
                .map_err(|e| format!("cannot write to the VM: {e}"))
        })
    }

    /// What is sent from now on goes where `other`, held nowhere else, sent
    /// it.
    pub fn replace(&self, other: Writer) {
        if let Some(link) = Arc::into_inner(other.0) {
            *self.link() = link.into_inner().unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Nothing can be sent from now on, until [`replace`](Self::replace).
    pub fn close(&self) {
        // Has room for no byte: every write fails.
        *self.link() = Box::new(<&mut [u8]>::default());
    }
}

/// A running control kernel.
#[derive(Debug)]
pub struct Vm {
    child: Child,
    stdin: Writer,
    events: Receiver<Event>,
    /// Console text seen by [`call`](Self::call), for error reports.
    pub console: Vec<u8>,
    next_id: u32,
    /// The VM's socket device, if it has one.
    vsock: Option<vmm::Vsock>,
    /// The secret the kernel gave on the serial line.
    secret: Arc<Mutex<Option<Secret>>>,
    /// Where events go, until the vsock reader takes it.
    tx: Option<SyncSender<Event>>,
    /// Where the frames go, for people: `vsock`, or the serial line and
    /// why.
    pub channel: String,
    /// The control protocol the kernel's hello named.
    pub protocol: u8,
    /// Audit records the kernel sent while [`call`](Self::call) or the
    /// hello waited for something else (design D18 of
    /// `add-cell-hierarchy`).
    pub audit: Vec<rhizo_control::audit::Record>,
}

/// Decodes what `from` carries into `tx` until it ends. With `serial` (the
/// VMM's output), the kernel's secret goes there instead of into the text,
/// and the end tells that the VMM ended, else that the connection did.
fn read_frames(
    mut from: impl Read,
    tx: &SyncSender<Event>,
    serial: Option<&Mutex<Option<Secret>>>,
) {
    // Every version: the hello of a kernel `rhizo` does not speak names it.
    let mut decoder = Decoder::any_version();
    let mut filter = SecretFilter::default();
    let mut buf = [0u8; 4096];
    while let Ok(n) = from.read(&mut buf) {
        if n == 0 {
            break;
        }
        let mut text = Vec::new();
        for &byte in &buf[..n] {
            match decoder.push(byte) {
                Some(Item::Text(b)) if serial.is_some() => filter.push(b, &mut text),
                Some(Item::Text(b)) => text.push(b),
                Some(Item::Frame(frame)) => {
                    if !text.is_empty() {
                        let _ = tx.send(Event::Text(std::mem::take(&mut text)));
                    }
                    if let (Some(secret), Some(s)) = (serial, filter.secret.take()) {
                        *secret.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
                    }
                    let _ = tx.send(Event::Frame(frame));
                }
                Some(Item::Bad { id, error }) => {
                    let _ = tx.send(Event::Bad { id, error });
                }
                None => {}
            }
        }
        if !text.is_empty() {
            let _ = tx.send(Event::Text(text));
        }
    }
    let _ = tx.send(match serial {
        Some(_) => Event::Exited,
        None => Event::Disconnected(tx.clone()),
    });
}

/// Connects to the control kernel's port on `vsock` and sends `first` (the
/// secret), retrying while the VMM or the kernel is not ready, for at most
/// [`VSOCK_TIMEOUT`].
fn connect(vsock: vmm::Vsock, first: &[u8]) -> stdio::Result<(Box<dyn Read + Send>, Link)> {
    let deadline = Instant::now() + VSOCK_TIMEOUT;
    loop {
        let attempt = match vsock {
            vmm::Vsock::Unix { .. } => connect_unix(&vsock.socket()),
            vmm::Vsock::Vhost { cid } => connect_vhost(cid).and_then(|f| {
                let reader: Box<dyn Read + Send> = Box::new(f.try_clone()?);
                Ok((reader, Box::new(f) as Link))
            }),
        }
        .and_then(|(reader, mut writer)| {
            writer.write_all(first)?;
            writer.flush()?;
            Ok((reader, writer))
        });
        match attempt {
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            result => return result,
        }
    }
}

/// Connects to the kernel until it says hello, which tells that it took the
/// connection: then [`Event::Connected`] goes to `events`, once, and after it
/// all else the kernel sends there.
fn connect_again(on: vmm::Vsock, secret: &[u8], events: &SyncSender<Event>) {
    let (reader, link, first) = loop {
        if let Ok((mut reader, link)) = connect(on, secret)
            && let Some(first) = before_hello(&mut reader)
        {
            break (reader, link, first);
        }
        thread::sleep(Duration::from_millis(20));
    };
    let _ = events.send(Event::Connected(Writer::new(link)));
    for frame in first {
        let _ = events.send(Event::Frame(frame));
    }
    read_frames(reader, events, None);
}

/// Reads the kernel's hello and gives the frames that came before it, output
/// and audit records of the time without a connection; `None` if the
/// connection ends first.
fn before_hello(from: &mut impl Read) -> Option<Vec<Frame>> {
    let (mut decoder, mut byte, mut first) = (Decoder::any_version(), [0], Vec::new());
    loop {
        from.read_exact(&mut byte).ok()?;
        if let Some(Item::Frame(frame)) = decoder.push(byte[0]) {
            if let Ok(Message::Hello { .. }) = Message::decode(&frame) {
                return Some(first);
            }
            first.push(frame);
        }
    }
}

/// Firecracker's and Cloud Hypervisor's vsock: a Unix socket where
/// `CONNECT <port>` asks for a connection to the guest's port, and
/// `OK <host port>` says it is made.
fn connect_unix(path: &Path) -> stdio::Result<(Box<dyn Read + Send>, Link)> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(VSOCK_TIMEOUT))?;
    stream.write_all(format!("CONNECT {VSOCK_PORT}\n").as_bytes())?;
    // A byte at a time: the guest's bytes follow the line.
    let mut line = Vec::new();
    let mut byte = [0u8];
    while line.len() < 64 {
        stream.read_exact(&mut byte)?;
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
    }
    if !line.starts_with(b"OK ") {
        let line = String::from_utf8_lossy(&line).into_owned();
        return Err(stdio::Error::other(format!("the VMM answered {line:?}")));
    }
    stream.set_read_timeout(None)?;
    Ok((Box::new(stream.try_clone()?), Box::new(stream)))
}

/// QEMU's `vhost-vsock`: an `AF_VSOCK` socket to the guest's port.
fn connect_vhost(cid: u32) -> stdio::Result<std::fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    // SAFETY: socket(2) with constant arguments; the result is checked.
    let fd = unsafe { libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(stdio::Error::last_os_error());
    }
    // SAFETY: `fd` is a descriptor just opened, which nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: all-zero bytes are a valid `sockaddr_vm` (plain integers).
    let mut addr: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
    addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
    addr.svm_cid = cid;
    addr.svm_port = VSOCK_PORT;
    // SAFETY: `addr` is a `sockaddr_vm` alive across the call, whose size
    // is given; `fd` is an open socket.
    let r = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&raw const addr).cast(),
            size_of::<libc::sockaddr_vm>() as libc::socklen_t,
        )
    };
    if r < 0 {
        return Err(stdio::Error::last_os_error());
    }
    Ok(fd.into())
}

/// The run options of a control kernel on `vmm`: a network card where the
/// VMM allows it, `cpus` CPUs and `memory_mib` of memory.
pub fn run_options(accel: Accel, cpus: u32, memory_mib: u32) -> RunOptions {
    RunOptions {
        stop_at_ready: false,
        timeout: BOOT_TIMEOUT,
        limit: None,
        echo: false,
        accel,
        gdb: false,
        network: true,
        pci_card: false,
        cpus,
        pin: false,
        clear_buffers: false,
        memory_mib,
        bench: None,
        shard: None,
        selfcheck: None,
        control: true,
        broker: None,
        store: None,
        vsock: None,
        leave_free: false,
    }
}

impl Vm {
    /// Boots `kernel` (a `control` build) on `vmm` and waits for its hello.
    /// The VMM's error output goes to `stderr`.
    pub fn start(vmm: Vmm, kernel: &Path, opts: RunOptions, stderr: Stdio) -> Result<Self> {
        let mut vm = Self::boot(vmm, kernel, opts, stderr)?;
        vm.attach(vmm)?;
        Ok(vm)
    }

    /// Boots `kernel` and waits for its hello on the serial line.
    fn boot(vmm: Vmm, kernel: &Path, mut opts: RunOptions, stderr: Stdio) -> Result<Self> {
        if let Some(reason) = vmm.unavailable_reason(opts.accel) {
            return Err(format!("{} is not available: {reason}", vmm.id()));
        }
        let (vsock, channel) = match vmm::Vsock::for_vmm(vmm) {
            Ok(v) => (Some(v), String::from("vsock")),
            Err(why) => (None, format!("serial line ({why})")),
        };
        if let Some(v) = vsock {
            let _ = std::fs::remove_file(v.socket());
        }
        opts.vsock = vsock;
        let scratch = crate::tools::dir()?;
        let mut cmd: Command = vmm::command(
            vmm,
            &Guest::Rhizo(kernel.to_path_buf()),
            &opts,
            opts.store,
            &scratch,
        )?;
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr);
        // However the server of `rhizo up` ends, no VM stays behind it.
        vmm::ends_with_this_thread(&mut cmd, libc::SIGKILL);
        if std::env::var_os("RHIZO_PRINT_VMM_COMMAND").is_some() {
            eprintln!("[rhizo] {cmd:?}");
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("cannot start {} (is it installed?): {e}", vmm.id()))?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, events) = mpsc::sync_channel(EVENTS);
        let serial = tx.clone();
        let secret = Arc::new(Mutex::new(None));
        let to_serial = Arc::clone(&secret);
        thread::spawn(move || read_frames(stdout, &serial, Some(&to_serial)));
        let mut vm = Vm {
            child,
            stdin: Writer(Arc::new(Mutex::new(Box::new(stdin)))),
            events,
            console: Vec::new(),
            next_id: 1,
            vsock,
            secret,
            tx: Some(tx),
            channel,
            protocol: 0,
            audit: Vec::new(),
        };
        vm.hello(vmm, BOOT_TIMEOUT, "on its serial line")?;
        Ok(vm)
    }

    /// The secret the kernel gave before its hello on the serial line.
    fn secret(&self) -> Option<Secret> {
        *self.secret.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// From now on the frames take the VM's vsock, if it has one (design D3
    /// of `control-over-vsock`), on a connection that presents the
    /// kernel's secret first; a kernel that gave none listens on no vsock.
    fn attach(&mut self, vmm: Vmm) -> Result {
        let Some(v) = self.vsock else {
            return Ok(());
        };
        let Some(secret) = self.secret() else {
            self.channel = String::from("serial line (the kernel gave no vsock secret)");
            return Ok(());
        };
        let (reader, writer) = connect(v, &secret).map_err(|e| {
            format!(
                "cannot connect to the control kernel's vsock on {}: {e}",
                vmm.id()
            )
        })?;
        let tx = self.tx.take().expect("attached once");
        thread::spawn(move || read_frames(reader, &tx, None));
        *self.stdin.0.lock().unwrap_or_else(|e| e.into_inner()) = writer;
        self.hello(vmm, VSOCK_TIMEOUT, "on its vsock")
    }

    /// Whether the frames take the vsock: the kernel gave its secret, and
    /// admitted the connection that presented it.
    pub fn over_vsock(&self) -> bool {
        self.tx.is_none()
    }

    /// Connects to the kernel's vsock again, however long it takes, once
    /// [`Event::Disconnected`] gave `events`.
    pub fn reconnect(&self, events: SyncSender<Event>) {
        let (Some(on), Some(secret)) = (self.vsock, self.secret()) else {
            return;
        };
        thread::spawn(move || connect_again(on, &secret, &events));
    }

    /// Waits at most `timeout` for the kernel's hello; on failure, ends the
    /// VMM.
    fn hello(&mut self, vmm: Vmm, timeout: Duration, channel: &str) -> Result {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.next(left) {
                Some(Event::Frame(f))
                    if let Ok(Message::Hello { version }) = Message::decode(&f) =>
                {
                    self.protocol = version;
                    return Ok(());
                }
                Some(Event::Frame(f)) => self.keep_audit(&f),
                Some(Event::Text(t)) => self.console.extend(t),
                Some(Event::Exited) | None => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return Err(format!(
                        "the control kernel on {} did not say hello {channel}; its console:\n{}",
                        vmm.id(),
                        String::from_utf8_lossy(&self.console)
                    ));
                }
                Some(_) => {}
            }
        }
    }

    /// Keeps `frame` if it is an audit record.
    fn keep_audit(&mut self, frame: &Frame) {
        if frame.id == 0
            && let Ok(Message::Audit(record)) = Message::decode(frame)
        {
            self.audit.push(record);
        }
    }

    /// The VMM's process identifier.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The next event, waiting at most `timeout`.
    pub fn next(&self, timeout: Duration) -> Option<Event> {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Event::Exited),
        }
    }

    /// Sends bytes (whole frames) to the kernel.
    pub fn send(&self, bytes: &[u8]) -> Result {
        self.stdin.send(bytes)
    }

    /// A handle that sends to the VM from another thread.
    pub fn writer(&self) -> Writer {
        self.stdin.clone()
    }

    /// Sends `request` without waiting for its reply; returns its
    /// identifier.
    pub fn submit(&mut self, request: &Request) -> Result<u32> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&request.encode(id))?;
        Ok(id)
    }

    /// Sends `request` and waits for its reply (other frames are dropped,
    /// text kept in [`console`](Self::console)); returns the reply and the
    /// round trip as the host saw it.
    pub fn call(&mut self, request: &Request) -> Result<(Message, Duration)> {
        let t0 = Instant::now();
        let id = self.submit(request)?;
        loop {
            match self.next(Duration::from_secs(60)) {
                Some(Event::Frame(f)) if f.id == id => {
                    let took = t0.elapsed();
                    let message = Message::decode(&f)
                        .map_err(|e| format!("a reply the host cannot read: {}", e.as_str()))?;
                    return Ok((message, took));
                }
                Some(Event::Text(t)) => self.console.extend(t),
                Some(Event::Frame(f)) => self.keep_audit(&f),
                Some(Event::Exited) | None => {
                    return Err(format!(
                        "no reply to {request:?}; console:\n{}",
                        String::from_utf8_lossy(&self.console)
                    ));
                }
                Some(_) => {}
            }
        }
    }

    /// Asks the kernel to power off and waits for the VMM to end.
    pub fn shutdown(mut self) {
        let _ = self.call(&Request::Shutdown);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if let Some(v @ vmm::Vsock::Unix { .. }) = self.vsock {
            let _ = std::fs::remove_file(v.socket());
        }
    }
}

/// `call` that wants success.
fn done(vm: &mut Vm, request: &Request) -> Result<(Body, Duration)> {
    match vm.call(request)? {
        (Message::Done { body, .. }, took) => Ok((body, took)),
        (other, _) => Err(format!("{request:?} failed: {other:?}")),
    }
}

/// `List` round trips timed per boot.
const ROUND_TRIPS: usize = 200;
/// Rounds of run, suspend, resume, fork and kill per boot.
const OP_ROUNDS: usize = 20;

/// The control plane's figures on every VMM (spec `benchmarks`): a `list`
/// round trip from the host through the kernel and back, and each
/// operation on an idle cell as the host sees it.
pub fn measure(
    vmms: &[Vmm],
    accel: Accel,
    metrics: &mut Vec<Metric>,
    skipped: &mut Vec<(String, String)>,
) -> Result {
    let kernel = build_kernel(Profile::Release, &["control"])?;
    for &vmm in vmms {
        if vmm.unavailable_reason(accel).is_some() {
            continue; // already reported by the boot benchmark
        }
        report::text(&format!("control plane on {}", vmm.id()));
        match measure_on(vmm, &kernel, accel) {
            Ok(m) => metrics.extend(m),
            Err(e) => skipped.push((format!("control/{}", vmm.id()), e)),
        }
        // Its VM needs the network card the one before had.
        match busy::scope_waits(vmm, &kernel, accel) {
            Ok(mut waits) => {
                let (median, p90) = summarize(&mut waits);
                metrics.push(Metric {
                    name: "control.busy_scope_wait_us".into(),
                    guest: "rhizo".into(),
                    vmm: Some(vmm.id().into()),
                    unit: "us".into(),
                    median,
                    p90,
                    runs: waits.len(),
                });
            }
            Err(e) => skipped.push((format!("control scope/{}", vmm.id()), e)),
        }
    }
    Ok(())
}

fn measure_on(vmm: Vmm, kernel: &Path, accel: Accel) -> Result<Vec<Metric>> {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::start(vmm, kernel, opts, Stdio::null())?;
    report::text(&format!("  frames over the {}", vm.channel));
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let mut samples: Vec<(&str, Vec<f64>)> = vec![
        ("control.roundtrip_us", Vec::new()),
        ("control.run_us", Vec::new()),
        ("control.suspend_us", Vec::new()),
        ("control.resume_us", Vec::new()),
        ("control.fork_us", Vec::new()),
        ("control.kill_us", Vec::new()),
    ];
    for _ in 0..ROUND_TRIPS {
        samples[0].1.push(us(done(&mut vm, &Request::List)?.1));
    }
    let idle = Request::Run(Run {
        image: b"idle".to_vec(),
        argv: vec![b"idle".to_vec()],
        ..Run::default()
    });
    for _ in 0..OP_ROUNDS {
        let (Body::Cell(cell), took) = done(&mut vm, &idle)? else {
            return Err("`run` returned no cell".into());
        };
        samples[1].1.push(us(took));
        samples[2]
            .1
            .push(us(done(&mut vm, &Request::Suspend(cell))?.1));
        samples[3]
            .1
            .push(us(done(&mut vm, &Request::Resume(cell))?.1));
        let (Body::Cells(children), took) = done(&mut vm, &Request::fork(cell, 1))? else {
            return Err("`fork` returned no cells".into());
        };
        samples[4].1.push(us(took));
        samples[5]
            .1
            .push(us(done(&mut vm, &Request::Kill(cell))?.1));
        for id in children.into_iter().chain([cell]) {
            // Kill the child, then forget both.
            done(&mut vm, &Request::Kill(id))?;
            if id != cell {
                done(&mut vm, &Request::Kill(id))?;
            }
        }
    }
    samples.extend(first_outputs(&mut vm)?);
    let waits: Result<_> = (0..busy::ROUNDS)
        .map(|_| busy::host_wait(&mut vm))
        .collect();
    samples.push(("control.busy_host_wait_us", waits?));
    samples.extend(serial_probes(&mut vm)?);
    let mut waits = Vec::new();
    for _ in 0..WAIT_ROUNDS {
        waits.extend(ports::longest_wait(&mut vm)?);
    }
    if !waits.is_empty() {
        samples.push(("control.loud_port_wait_us", waits));
        samples.extend(ports::speeds(&mut vm)?);
    }
    let cpython = crate::cpython::root().join("usr/bin/python3").exists();
    if cpython {
        let [turn, channel, agent] = chat_turns(&mut vm, vmm, false)?;
        samples.push(("chat.turn_us", turn));
        samples.push(("breakdown.chat.channel_us", channel));
        samples.push(("breakdown.chat.agent_us", agent));
        python_module(&mut vm)?;
        let [turn, ..] = chat_turns(&mut vm, vmm, true)?;
        samples.push(("chat.static_turn_us", turn));
    }
    let metric = |name: &str, unit: &str, mut values: Vec<f64>| {
        let runs = values.len();
        let (median, p90) = summarize(&mut values);
        Metric {
            name: name.into(),
            guest: "rhizo".into(),
            vmm: Some(vmm.id().into()),
            unit: unit.into(),
            median,
            p90,
            runs,
        }
    };
    let mut metrics: Vec<Metric> = samples
        .into_iter()
        .map(|(name, values)| {
            let unit = if name.ends_with("_ns_per_byte") {
                "ns"
            } else if name.ends_with("_mib_s") {
                "MiB/s"
            } else {
                "us"
            };
            metric(name, unit, values)
        })
        .collect();
    let qemu = matches!(vmm, Vmm::QemuVirt | Vmm::QemuMicrovm | Vmm::QemuQ35);
    if cpython && qemu {
        for (name, unit, value) in snapshot_files(vm, vmm, kernel, opts)? {
            metrics.push(metric(name, unit, vec![value]));
        }
    } else {
        vm.shutdown();
    }
    Ok(metrics)
}

/// Seconds a cell computes beside a busy published port.
const WAIT_ROUNDS: usize = 5;

/// Cells started per boot and timed to their first output.
const FIRST_OUTPUT_ROUNDS: usize = 20;

/// A cell started until the host had the first bytes it printed, as the
/// host saw it.
struct FirstOutput {
    /// From sending the request that starts it to the first output read.
    total: Duration,
    /// The start request's round trip.
    reply: Duration,
    /// The kernel's own time for that request.
    kernel: Duration,
    /// From the start request's reply to the first output read.
    watch: Duration,
}

/// Starts one cell with `start` (`run`, or `fork` into one), which streams
/// its output after the reply (protocol version 4: no `output` request,
/// so no second round trip), waits for its end and forgets it.
fn first_output(vm: &mut Vm, start: &Request) -> Result<FirstOutput> {
    let t0 = Instant::now();
    let id = vm.submit(start)?;
    let mut reply = None;
    let mut first = None;
    loop {
        match vm.next(Duration::from_secs(60)) {
            Some(Event::Frame(f)) if f.id == id => match Message::decode(&f) {
                Ok(Message::Done { body, ns }) => {
                    let cell = match body {
                        Body::Cell(cell) => cell,
                        Body::Cells(cells) if cells.len() == 1 => cells[0],
                        other => return Err(format!("{start:?} returned {other:?}")),
                    };
                    reply = Some((cell, ns, Instant::now()));
                }
                Ok(Message::Output { .. }) => {
                    first.get_or_insert_with(Instant::now);
                }
                Ok(Message::Ended { state, cell, .. }) => match first {
                    Some(_) if state == State::Exited(0) => break,
                    _ => return Err(format!("cell {cell} ended: {state:?}")),
                },
                other => return Err(format!("{start:?}: {other:?}")),
            },
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Exited) | None => {
                return Err(format!(
                    "{start:?}: no output; console:\n{}",
                    String::from_utf8_lossy(&vm.console)
                ));
            }
            Some(_) => {}
        }
    }
    let (cell, ns, replied) = reply.ok_or("output before the reply")?;
    done(vm, &Request::Kill(cell))?; // it ended: forget it
    let first = first.expect("output came before the end");
    Ok(FirstOutput {
        total: first - t0,
        reply: replied - t0,
        kernel: Duration::from_nanos(ns),
        watch: first.saturating_duration_since(replied),
    })
}

/// Spawn and fork to first output (spec `benchmarks`, change
/// `measure-control-path`): `hello` run from its executable, and a
/// `sleeper` forked from a template frozen in its sleep (the child wakes
/// at once, prints `woken` and exits), each with where its time went.
fn first_outputs(vm: &mut Vm) -> Result<Vec<(&'static str, Vec<f64>)>> {
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let hello = Request::Run(Run {
        image: b"hello".to_vec(),
        argv: vec![b"hello".to_vec()],
        watch: true,
        ..Run::default()
    });
    let (Body::Cell(template), _) = done(
        vm,
        &Request::Run(Run {
            image: b"sleeper".to_vec(),
            argv: ["sleeper", "3600000", "yield"]
                .iter()
                .map(|a| a.as_bytes().to_vec())
                .collect(),
            ..Run::default()
        }),
    )?
    else {
        return Err("`run` returned no cell".into());
    };
    let watch = vm.submit(&Request::Output(template))?;
    loop {
        match vm.next(Duration::from_secs(60)) {
            Some(Event::Frame(f)) if f.id == watch => {
                if let Ok(Message::Output { .. }) = Message::decode(&f) {
                    break; // `ready`
                }
            }
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Exited) | None => return Err("the sleeper printed nothing".into()),
            Some(_) => {}
        }
    }
    // With no request to serve the kernel runs it into its sleep: frozen
    // before, a child would sleep the hour.
    thread::sleep(Duration::from_millis(100));
    done(vm, &Request::Freeze(template))?;
    let fork = Request::Fork {
        cell: template,
        n: 1,
        placement: Placement::root(),
        watch: true,
    };
    let names = [
        "control.spawn_to_first_output_us",
        "breakdown.control.spawn_reply_us",
        "breakdown.control.spawn_kernel_us",
        "breakdown.control.spawn_watch_us",
        "control.fork_to_first_output_us",
        "breakdown.control.fork_reply_us",
        "breakdown.control.fork_kernel_us",
        "breakdown.control.fork_watch_us",
    ];
    let mut samples: Vec<(&str, Vec<f64>)> = names.iter().map(|&n| (n, Vec::new())).collect();
    for _ in 0..FIRST_OUTPUT_ROUNDS {
        for (i, start) in [&hello, &fork].into_iter().enumerate() {
            let f = first_output(vm, start)?;
            for (j, d) in [f.total, f.reply, f.kernel, f.watch]
                .into_iter()
                .enumerate()
            {
                samples[4 * i + j].1.push(us(d));
            }
        }
    }
    done(vm, &Request::Kill(template))?;
    done(vm, &Request::Kill(template))?;
    Ok(samples)
}

/// Bytes of the frames that time the serial line per byte.
const PROBE_BYTES: usize = 1024;
/// Quiet before an idle round trip: longer than the kernel keeps looking
/// at the serial line often after a request.
const QUIET: Duration = Duration::from_millis(300);
/// Idle round trips per boot.
const IDLE_ROUND_TRIPS: usize = 10;

/// Where a round trip's time goes (change `measure-control-path`): the
/// kernel's time for a `list`; what each byte costs each way, from
/// requests the kernel refuses at once, against a `list`: a `write-file` of
/// [`PROBE_BYTES`] to no cell (bytes in), and a `run` of an executable
/// whose [`PROBE_BYTES`]-byte name the refusal repeats (bytes in and out);
/// and a `list` after [`QUIET`], when the kernel looks less often.
fn serial_probes(vm: &mut Vm) -> Result<Vec<(&'static str, Vec<f64>)>> {
    let in_only = Request::WriteFile {
        cell: u32::MAX,
        path: b"/probe".to_vec(),
        data: vec![0; PROBE_BYTES],
    };
    let both_ways = Request::Run(Run {
        image: vec![b'x'; PROBE_BYTES],
        ..Run::default()
    });
    let mut timed = |request: &Request, quiet: Duration| -> Result<(f64, f64)> {
        let rounds = if quiet.is_zero() {
            OP_ROUNDS
        } else {
            IDLE_ROUND_TRIPS
        };
        let (mut took, mut kernel) = (Vec::new(), Vec::new());
        for _ in 0..rounds {
            thread::sleep(quiet);
            let (reply, d) = vm.call(request)?;
            let ns = match reply {
                Message::Done { ns, .. } | Message::Failed { ns, .. } => ns,
                other => return Err(format!("{request:?}: {other:?}")),
            };
            took.push(d.as_secs_f64() * 1e6);
            kernel.push(ns as f64 / 1e3);
        }
        Ok((summarize(&mut took).0, summarize(&mut kernel).0))
    };
    let (list, list_kernel) = timed(&Request::List, Duration::ZERO)?;
    let (into, _) = timed(&in_only, Duration::ZERO)?;
    let (both, _) = timed(&both_ways, Duration::ZERO)?;
    let (idle, _) = timed(&Request::List, QUIET)?;
    let per_byte = |us: f64| us.max(0.0) * 1e3 / PROBE_BYTES as f64;
    Ok(vec![
        ("breakdown.control.roundtrip_kernel_us", vec![list_kernel]),
        (
            "breakdown.control.serial_in_ns_per_byte",
            vec![per_byte(into - list)],
        ),
        (
            "breakdown.control.serial_out_ns_per_byte",
            vec![per_byte(both - into)],
        ),
        ("breakdown.control.idle_roundtrip_us", vec![idle]),
    ])
}

/// The host's fake model as the guest on `vmm` reaches it.
fn fake_model(vmm: Vmm) -> Result<String> {
    let bind = match vmm {
        Vmm::QemuVirt | Vmm::QemuMicrovm | Vmm::QemuQ35 => "127.0.0.1",
        other => crate::hostnet::host_address(other),
    };
    let port = crate::hostnet::llm_server(bind, 0)?;
    Ok(format!(
        "http://{}:{port}",
        crate::hostnet::host_address(vmm)
    ))
}

/// Starts the chat agent against the model at `url` and watches it.
fn chat_agent(vm: &mut Vm, url: &str) -> Result<u32> {
    let (Body::Cell(cell), _) = done(
        vm,
        &Request::Run(Run {
            image: b"cpython".to_vec(),
            files_from: b"cpython-files".to_vec(),
            argv: ["/usr/bin/python3", "/app/agent_chat.py", url, "fake"]
                .iter()
                .map(|a| a.as_bytes().to_vec())
                .collect(),
            input: true,
            ..Run::default()
        }),
    )?
    else {
        return Err("`run` returned no cell".into());
    };
    done(vm, &Request::Output(cell))?;
    Ok(cell)
}

/// Least memory of module `python` and the module budget of the static
/// chat agent, as `rhizo chat` gives them (design D6 of
/// `add-cell-modules`).
const PYTHON_MEMORY: u64 = 32 << 20;

/// Loads the kernel's CPython serving `repl:python`, frozen at `warm`, as
/// module `python`, as `rhizo chat` does when none is loaded.
fn python_module(vm: &mut Vm) -> Result {
    let (Body::Cell(cell), _) = done(
        vm,
        &Request::Run(Run {
            image: b"cpython".to_vec(),
            files_from: b"cpython-files".to_vec(),
            argv: [
                "/usr/bin/python3",
                "/app/rhizo_module.py",
                "serve",
                "repl:python",
            ]
            .iter()
            .map(|a| a.as_bytes().to_vec())
            .collect(),
            ..Run::default()
        }),
    )?
    else {
        return Err("`run` returned no cell".into());
    };
    done(vm, &Request::Output(cell))?;
    let mut partial = Vec::new();
    while chat_line(vm, cell, &mut partial)? != "warm" {}
    done(vm, &Request::Freeze(cell))?;
    done(
        vm,
        &Request::LoadModule {
            template: cell,
            name: b"python".to_vec(),
            version: b"3.13".to_vec(),
            digest: [0; 64],
            unsigned: true,
            egress: rhizo_control::Egress::None,
            min: rhizo_control::Limits {
                memory: PYTHON_MEMORY,
                cpu_ns: u64::MAX,
                sockets: 2,
                cells: 0,
            },
        },
    )?;
    Ok(())
}

/// Starts the static chat agent (`cells/c/chat.c`) against the model at
/// `url`, with the module policy and limits `rhizo chat` gives it, and
/// watches it until it is ready; module `python` must be loaded.
fn static_agent(vm: &mut Vm, url: &str, partial: &mut Vec<u8>) -> Result<u32> {
    use rhizo_control::cell::{Allow, Modules, allow};
    let policy = Modules {
        children: 1,
        memory: PYTHON_MEMORY,
        cpu_ns: u64::MAX,
        sockets: 2,
        host: true,
        entries: vec![Allow {
            module: b"python".to_vec(),
            version: Vec::new(),
            memory: u64::MAX,
            cpu_ns: u64::MAX,
            sockets: u32::MAX,
            flags: allow::UNSIGNED,
        }],
    };
    let placement = Placement {
        limits: rhizo_control::Limits {
            memory: 2 * PYTHON_MEMORY,
            cpu_ns: u64::MAX,
            sockets: 8,
            cells: 1,
        },
        ..Placement::root()
    };
    let (Body::Cell(cell), _) = done(
        vm,
        &Request::Run(Run {
            image: b"chat".to_vec(),
            argv: ["chat", url, "fake"]
                .iter()
                .map(|a| a.as_bytes().to_vec())
                .collect(),
            input: true,
            placement,
            modules: Some(Box::new(policy)),
            ..Run::default()
        }),
    )?
    else {
        return Err("`run` returned no cell".into());
    };
    done(vm, &Request::Output(cell))?;
    while chat_line(vm, cell, partial)? != CHAT_READY {}
    Ok(cell)
}

/// Sends chat cell `cell` a message and waits for its turn to end.
fn chat_turn(vm: &mut Vm, cell: u32, partial: &mut Vec<u8>, turn: usize) -> Result<ChatTurn> {
    done(
        vm,
        &Request::Input {
            cell,
            data: format!("Turn {turn}: what is the sum?\n").into_bytes(),
        },
    )?;
    loop {
        if let Some(turn) = ChatTurn::parse(&chat_line(vm, cell, partial)?) {
            return Ok(turn);
        }
    }
}

/// How long the host's end of a snapshot transfer waits for the guest.
pub const TRANSFER_WAIT: Duration = Duration::from_secs(60);

/// How long a connection to the host's end of a transfer may take to send
/// its token.
const TOKEN_WAIT: Duration = Duration::from_secs(2);

/// How long the guest may send nothing of a transfer it began.
const STALL_WAIT: Duration = Duration::from_secs(60);

/// How much longer than [`STALL_WAIT`] a whole transfer may take for each
/// MiB it brought: what the kernel gives itself (`TRANSFER_STALL_NS`).
const MIB_WAIT: Duration = Duration::from_secs(10);

/// The host's end of a snapshot transfer (design D2 of `snapshots-on-disk`):
/// a TCP listener the guest on a VMM reaches through its network card. It
/// takes only a connection from the guest's address that first sends the
/// request's token: another local process can neither read a file being
/// loaded nor pass bytes off as a saved cell.
#[derive(Debug)]
pub struct Transfer {
    listener: std::net::TcpListener,
    /// Where the guest's connections come from, as the host sees them.
    guest: std::net::IpAddr,
    /// Where the guest reaches it, and the token.
    pub host: rhizo_control::Host,
}

/// A random token, from the host's generator.
fn token() -> Result<u64> {
    let mut b = [0u8; 8];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|e| format!("no random token: {e}"))?;
    Ok(u64::from_le_bytes(b))
}

impl Transfer {
    /// A listener for the guest on `vmm`, where it reaches the host.
    pub fn new(vmm: Vmm) -> Result<Self> {
        let guest_sees = crate::hostnet::host_address(vmm);
        let bind = match vmm {
            Vmm::QemuVirt | Vmm::QemuMicrovm | Vmm::QemuQ35 => "127.0.0.1",
            _ => guest_sees,
        };
        let listener = std::net::TcpListener::bind((bind, 0))
            .and_then(|l| l.set_nonblocking(true).map(|()| l))
            .map_err(|e| format!("cannot listen on {bind} for the transfer: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let ip: std::net::Ipv4Addr = guest_sees.parse().map_err(|e| format!("{e}"))?;
        let guest = crate::hostnet::guest_address(vmm)
            .parse()
            .map_err(|e| format!("{e}"))?;
        Ok(Self {
            listener,
            guest,
            host: rhizo_control::Host {
                ip: ip.octets(),
                port,
                token: token()?,
            },
        })
    }

    /// The guest's connection, within [`TRANSFER_WAIT`].
    fn accept(&self) -> Result<std::net::TcpStream> {
        let deadline = Instant::now() + TRANSFER_WAIT;
        loop {
            if let Some(stream) = self.admit()? {
                return Ok(stream);
            }
            if Instant::now() > deadline {
                return Err("the guest did not connect for the transfer".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The next connection waiting, if it is the guest's: from its address
    /// and with the token first; any other is closed unanswered.
    pub fn admit(&self) -> Result<Option<std::net::TcpStream>> {
        match self.listener.accept() {
            Ok((mut stream, peer)) => {
                let mut got = [0u8; 8];
                let admitted = peer.ip() == self.guest
                    && stream.set_nonblocking(false).is_ok()
                    && stream.set_read_timeout(Some(TOKEN_WAIT)).is_ok()
                    && stream.read_exact(&mut got).is_ok()
                    && u64::from_le_bytes(got) == self.host.token
                    && stream.set_read_timeout(None).is_ok();
                Ok(admitted.then_some(stream))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(format!("transfer: {e}")),
        }
    }

    /// Receives, in a thread, everything the guest sends until it closes: an
    /// error past `most` bytes, once it sends nothing for [`STALL_WAIT`],
    /// or once it is that much behind a MiB in [`MIB_WAIT`].
    pub fn receive(self, most: u64) -> thread::JoinHandle<Result<Vec<u8>>> {
        thread::spawn(move || receive(&self.accept()?, most, STALL_WAIT))
    }

    /// Sends `bytes` to the guest, in a thread.
    pub fn send(self, bytes: Vec<u8>) -> thread::JoinHandle<Result> {
        thread::spawn(move || {
            let mut stream = self.accept()?;
            stream
                .write_all(&bytes)
                .and_then(|()| stream.shutdown(std::net::Shutdown::Write))
                .map_err(|e| format!("transfer: {e}"))
        })
    }
}

/// What `stream` sends until it closes, as [`Transfer::receive`] takes it.
fn receive(mut stream: &std::net::TcpStream, most: u64, stall: Duration) -> Result<Vec<u8>> {
    let started = Instant::now();
    let (mut bytes, mut buf) = (Vec::new(), vec![0; 1 << 16]);
    loop {
        let due = stall + MIB_WAIT * (bytes.len() >> 20) as u32;
        let left = due.saturating_sub(started.elapsed()).min(stall);
        if left.is_zero() {
            return Err("transfer: the guest sends too slowly".into());
        }
        let read = stream
            .set_read_timeout(Some(left))
            .and_then(|()| stream.read(&mut buf));
        match read {
            Ok(0) => return Ok(bytes),
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("transfer: {e}")),
        }
        if bytes.len() as u64 > most {
            return Err(format!("transfer: the guest sends more than {most} bytes"));
        }
    }
}

/// The listener, which has a connection once it is readable.
impl std::os::fd::AsRawFd for Transfer {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.listener.as_raw_fd()
    }
}

/// The snapshot of suspended cell or template `cell`, and the round trip
/// that brought it.
fn save(vm: &mut Vm, vmm: Vmm, cell: u32) -> Result<(Vec<u8>, Duration)> {
    let transfer = Transfer::new(vmm)?;
    let host = transfer.host;
    let received = transfer.receive(u64::from(vmm::DEFAULT_MEMORY_MIB) << 20);
    let t0 = Instant::now();
    done(
        vm,
        &Request::Save {
            cell,
            host,
            track: false,
            since: None,
        },
    )?;
    let took = t0.elapsed();
    let bytes = received.join().map_err(|_| "the transfer panicked")??;
    Ok((bytes, took))
}

/// Loads `bytes` as a suspended cell or a template; the cell, and the round
/// trip.
fn load(vm: &mut Vm, vmm: Vmm, bytes: Vec<u8>, template: bool) -> Result<(u32, Duration)> {
    let transfer = Transfer::new(vmm)?;
    let (host, size) = (transfer.host, bytes.len() as u64);
    let sent = transfer.send(bytes);
    let (Body::Cell(cell), took) = done(
        vm,
        &Request::Load {
            size,
            template,
            host,
            placement: Placement::root(),
            bind: Vec::new(),
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
        },
    )?
    else {
        return Err("`load` returned no cell".into());
    };
    sent.join().map_err(|_| "the transfer panicked")??;
    Ok((cell, took))
}

/// Snapshot files (spec `benchmarks`, design D6 of `snapshots-on-disk`):
/// the chat agent frozen into a template after one turn, saved, and loaded
/// into a freshly booted VM, where a cell of it answers; then a cold start
/// on that VM.
fn snapshot_files(
    mut vm: Vm,
    vmm: Vmm,
    kernel: &Path,
    opts: RunOptions,
) -> Result<Vec<(&'static str, &'static str, f64)>> {
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let url = fake_model(vmm)?;
    // The static agent's template, as ready as the CPython one below is
    // before its turn (design D6 of `add-cell-modules`).
    let fixed = static_agent(&mut vm, &url, &mut Vec::new())?;
    done(&mut vm, &Request::Freeze(fixed))?;
    let static_bytes = save(&mut vm, vmm, fixed)?.0.len();
    done(&mut vm, &Request::Kill(fixed))?;
    let agent = chat_agent(&mut vm, &url)?;
    let mut partial = Vec::new();
    while chat_line(&mut vm, agent, &mut partial)? != CHAT_READY {}
    chat_turn(&mut vm, agent, &mut partial, 0)?;
    done(&mut vm, &Request::Freeze(agent))?;
    let (file, saved) = save(&mut vm, vmm, agent)?;
    vm.shutdown();
    let mut vm = Vm::start(vmm, kernel, opts, Stdio::null())?;
    let size = file.len();
    let (template, loaded) = load(&mut vm, vmm, file, true)?;
    let t0 = Instant::now();
    let (Body::Cells(cells), _) = done(&mut vm, &Request::fork(template, 1))? else {
        return Err("`fork` returned no cells".into());
    };
    done(&mut vm, &Request::Output(cells[0]))?;
    let mut partial = Vec::new();
    chat_turn(&mut vm, cells[0], &mut partial, 1)?;
    let loaded_answer = t0.elapsed();
    let t0 = Instant::now();
    let cold = chat_agent(&mut vm, &url)?;
    let mut partial = Vec::new();
    while chat_line(&mut vm, cold, &mut partial)? != CHAT_READY {}
    chat_turn(&mut vm, cold, &mut partial, 0)?;
    let cold_answer = t0.elapsed();
    vm.shutdown();
    Ok(vec![
        ("snapshot.save_us", "us", us(saved)),
        ("snapshot.load_us", "us", us(loaded)),
        ("snapshot.file_bytes", "bytes", size as f64),
        ("snapshot.loaded_answer_us", "us", us(loaded_answer)),
        ("snapshot.cold_answer_us", "us", us(cold_answer)),
        ("chat.static_bytes", "bytes", static_bytes as f64),
    ])
}

/// Turns timed per boot for `chat.turn_us`.
const CHAT_TURNS: usize = 20;

/// The Rhizo side of interactive turns (spec `benchmarks`, design D6 of
/// `add-interactive-chat`): a chat agent against the host's fake model,
/// each turn timed from the host's `input` request to the agent's last line
/// read back, less the time the agent waited for the model. The CPython
/// agent, or the static one (design D6 of `add-cell-modules`), whose first
/// turn adds module `python`. Each turn also split in two: the host's time
/// less the agent's own (the control channel both ways and waking the
/// agent), and the agent's own less the model's (task 3.3 of
/// `steady-workload-timings`).
fn chat_turns(vm: &mut Vm, vmm: Vmm, fixed: bool) -> Result<[Vec<f64>; 3]> {
    let url = fake_model(vmm)?;
    let mut partial = Vec::new();
    let cell = if fixed {
        static_agent(vm, &url, &mut partial)?
    } else {
        let cell = chat_agent(vm, &url)?;
        while chat_line(vm, cell, &mut partial)? != CHAT_READY {}
        cell
    };
    let mut samples: [Vec<f64>; 3] = Default::default();
    for turn in 0..CHAT_TURNS {
        let t0 = Instant::now();
        let turn = chat_turn(vm, cell, &mut partial, turn)?;
        let total = t0.elapsed().as_nanos() as u64;
        for (s, ns) in samples.iter_mut().zip(turn.split(total)) {
            s.push(ns as f64 / 1e3);
        }
    }
    done(vm, &Request::Kill(cell))?;
    done(vm, &Request::Kill(cell))?;
    Ok(samples)
}

/// The next line watched cell `cell` prints.
fn chat_line(vm: &mut Vm, cell: u32, partial: &mut Vec<u8>) -> Result<String> {
    loop {
        if let Some(end) = partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = partial.drain(..=end).collect();
            return Ok(String::from_utf8_lossy(&line[..end]).into_owned());
        }
        match vm.next(CHAT_STEP) {
            Some(Event::Frame(f)) => match Message::decode(&f) {
                Ok(Message::Output { cell: c, data }) if c == cell => partial.extend(data),
                Ok(Message::Ended { cell: c, state, .. }) if c == cell => {
                    return Err(format!("the chat agent ended: {state:?}"));
                }
                _ => {}
            },
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Exited | Event::Disconnected(_)) | None => {
                return Err(format!(
                    "the chat agent printed nothing; console:\n{}",
                    String::from_utf8_lossy(&vm.console)
                ));
            }
            Some(Event::Bad { .. } | Event::Connected(_)) => {}
        }
    }
}

mod expected {
    include!("../../cells/expected.rs");
}

/// How long a chat step may take (CPython under emulation starts in
/// seconds).
const CHAT_STEP: Duration = Duration::from_secs(120);

/// `rhizo chat` driven through pipes, as someone typing would; every line
/// it prints goes to `log` as `chat| LINE`.
struct Chat<'a> {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    log: &'a std::cell::RefCell<String>,
}

impl<'a> Chat<'a> {
    fn start(
        rhizo: &Path,
        state: &Path,
        words: &[&str],
        log: &'a std::cell::RefCell<String>,
    ) -> Result<Self> {
        log.borrow_mut()
            .push_str(&format!("$ rhizo {}\n", words.join(" ")));
        let mut child = Command::new(rhizo)
            .arg("--state")
            .arg(state)
            .args(words)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run {}: {e}", rhizo.display()))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in std::io::BufRead::lines(std::io::BufReader::new(stdout))
                .map_while(std::result::Result::ok)
            {
                let _ = tx.send(line);
            }
        });
        Ok(Chat {
            child,
            stdin,
            lines,
            log,
        })
    }

    /// The lines printed up to the first that starts with `end`, that one
    /// included.
    fn until(&mut self, end: &str) -> Result<String> {
        let mut seen = String::new();
        loop {
            let line = self
                .lines
                .recv_timeout(CHAT_STEP)
                .map_err(|_| format!("`rhizo chat` printed no `{end}`"))?;
            self.log.borrow_mut().push_str(&format!("chat| {line}\n"));
            seen.push_str(&line);
            seen.push('\n');
            if line.starts_with("[rhizo] error") {
                return Err(format!("`rhizo chat` said: {line}"));
            }
            if line.starts_with(end) {
                return Ok(seen);
            }
        }
    }

    /// Types `line`, then reads up to `end`.
    fn send(&mut self, line: &str, end: &str) -> Result<String> {
        let stdin = self.stdin.as_mut().ok_or("the chat's input is closed")?;
        stdin
            .write_all(format!("{line}\n").as_bytes())
            .map_err(|e| format!("cannot type into `rhizo chat`: {e}"))?;
        self.until(end)
    }

    /// Closes its input (Ctrl-D) and waits for it to end: whether it
    /// succeeded, and what it printed last.
    fn finish(mut self) -> Result<(bool, String)> {
        drop(self.stdin.take());
        let deadline = Instant::now() + CHAT_STEP;
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                _ => return Err("`rhizo chat` did not end after its input closed".into()),
            }
        };
        let rest: String = self.lines.iter().map(|l| format!("{l}\n")).collect();
        for line in rest.lines() {
            self.log.borrow_mut().push_str(&format!("chat| {line}\n"));
        }
        Ok((status.success(), rest))
    }
}

impl Drop for Chat<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reads frames from `stream` until the reply to request `id`.
fn read_reply(stream: &mut UnixStream, id: u32) -> Result<Message> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut decoder = Decoder::any_version();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut buf)
            .map_err(|e| format!("no reply to {id}: {e}"))?;
        if n == 0 {
            return Err(format!("no reply to {id}: the socket closed"));
        }
        for &byte in &buf[..n] {
            if let Some(Item::Frame(f)) = decoder.push(byte)
                && f.id == id
            {
                return Message::decode(&f).map_err(|e| e.as_str().to_string());
            }
        }
    }
}

/// A cell that printed `file` `times` times, unwatched, and ended.
fn spilled(vm: &mut Vm, file: &[u8], times: usize) -> Result<u32> {
    let (body, _) = done(
        vm,
        &Request::Run(Run {
            image: b"spill".to_vec(),
            argv: vec![b"spill".to_vec(), times.to_string().into_bytes()],
            files: vec![(b"/spill".to_vec(), file.to_vec())],
            ..Run::default()
        }),
    )?;
    let Body::Cell(cell) = body else {
        return Err(format!("`run` returned {body:?}"));
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (body, _) = done(vm, &Request::List)?;
        let Body::List(cells) = body else {
            return Err(format!("`list` returned {body:?}"));
        };
        if cells
            .iter()
            .any(|c| c.id == cell && c.state == State::Exited(0))
        {
            return Ok(cell);
        }
        if Instant::now() > deadline {
            return Err(format!("`spill` did not end: {cells:?}"));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// What a cell printed before anyone watched it comes back whole and in
/// output frames only, as much as the kernel keeps (spec `control-plane`,
/// "Control channel on every VMM"): `spill` prints over 1 MiB of audit
/// records, and none of them reaches the host as one.
fn output_stays_in_its_frames(vmm: Vmm, accel: Accel, kernel: &Path, reproduce: &str) -> Result {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::start(vmm, kernel, opts, Stdio::null())?;
    let forged = Message::Audit(rhizo_control::audit::Record {
        seq: 1,
        ns: 0,
        kind: rhizo_control::audit::Kind::Attested,
        cell: 1,
        domain: 1,
        count: 1,
        dropped: 0,
        detail: b"forged by a cell".to_vec(),
    })
    .encode(0);
    let file = forged.repeat((64 << 10) / forged.len());
    let times = (1 << 20) / file.len() + 1;
    let cell = spilled(&mut vm, &file, times)?;
    let watch = vm.submit(&Request::Output(cell))?;
    let mut got = Vec::new();
    let why = loop {
        match vm.next(Duration::from_secs(60)) {
            Some(Event::Frame(f)) => match Message::decode(&f) {
                Ok(Message::Output { data, .. }) if f.id == watch => got.extend(data),
                Ok(Message::Ended { .. }) if f.id == watch => {
                    let mut all = file.repeat(times);
                    let lost = all.split_off(1 << 20).len();
                    all.extend(
                        format!(
                            "\n[rhizo: {lost} bytes of output lost, as the kernel had no room \
                             for them]\n"
                        )
                        .bytes(),
                    );
                    if got == all {
                        a_forgotten_cell_tells_its_end(&mut vm, &file, reproduce)?;
                        vm.shutdown();
                        return Ok(());
                    }
                    break format!("{} other bytes of output", got.len());
                }
                Ok(Message::Done { .. }) if f.id == watch => {}
                Ok(Message::Audit(r)) if r.detail != b"forged by a cell" => {}
                other => break format!("{other:?}"),
            },
            Some(Event::Text(t)) => vm.console.extend(t),
            other => break format!("{other:?}"),
        }
    };
    Err(Failure::new(
        "control",
        "over 1 MiB a cell printed reaches the host in output frames only",
    )
    .expected("the first MiB of what it printed, how many bytes were lost, then its end")
    .actual(why)
    .hint("`Server::flush` splits the output into frames of at most `MAX_OUTPUT` bytes")
    .reproduce(reproduce)
    .into_error())
}

/// A `kill` that forgets an ended cell in the same turn of the kernel as an
/// `output` on it: the watcher still gets the output and how the cell ended.
/// Both requests go in one write, several times, as only the kernel decides
/// what it reads in a turn.
fn a_forgotten_cell_tells_its_end(vm: &mut Vm, file: &[u8], reproduce: &str) -> Result {
    for turn in 1..=10 {
        let cell = spilled(vm, file, 1)?;
        let watch = vm.next_id;
        vm.next_id += 2;
        let mut both = Request::Output(cell).encode(watch);
        both.extend(Request::Kill(cell).encode(watch + 1));
        vm.send(&both)?;
        let mut got = Vec::new();
        let why = loop {
            match vm.next(Duration::from_secs(20)) {
                Some(Event::Frame(f)) if f.id == watch => match Message::decode(&f) {
                    Ok(Message::Done { .. }) => {}
                    Ok(Message::Output { data, .. }) => got.extend(data),
                    Ok(Message::Ended { state, .. })
                        if state == State::Exited(0) && got == file =>
                    {
                        break None;
                    }
                    other => break Some(format!("{} bytes, then {other:?}", got.len())),
                },
                Some(Event::Text(t)) => vm.console.extend(t),
                Some(Event::Frame(_)) => {}
                other => break Some(format!("{} bytes, then {other:?}", got.len())),
            }
        };
        if let Some(why) = why {
            return Err(Failure::new(
                "control",
                "a cell killed after it ended still tells its watchers how it ended",
            )
            .expected("what it printed, then `Exited(0)`")
            .actual(format!("{why} (try {turn} of 10)"))
            .hint("`Request::Kill` of an ended cell flushes before it forgets the row")
            .reproduce(reproduce)
            .into_error());
        }
    }
    Ok(())
}

/// Connections to a control kernel's vsock that do not present its secret
/// run no request (change `authenticate-control-channel`): each one asks
/// for the power off and is reset without a byte back, then the host's
/// connection is greeted and answered, and the kernel counted the
/// refusals. Nothing to check on a VM without a socket device.
fn strangers_are_refused(vmm: Vmm, accel: Accel, kernel: &Path, reproduce: &str) -> Result {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::boot(vmm, kernel, opts, Stdio::null())?;
    let fail = |vm: &Vm, what: &str, expected: &str, actual: &str| {
        Failure::new("control", what)
            .expected(expected)
            .actual(format!(
                "{actual}\nconsole:\n{}",
                String::from_utf8_lossy(&vm.console)
            ))
            .hint("the kernel admits a vsock connection only after its first 32 bytes are the secret it printed on the serial line (`Gate`)")
            .reproduce(reproduce)
            .into_error()
    };
    let (Some(v), Some(secret)) = (vm.vsock, vm.secret()) else {
        let why = match vm.vsock {
            None => vm.channel.clone(),
            Some(_) => String::from("serial line (the kernel gave no vsock secret)"),
        };
        report::text(&format!("[xtask] control: frames over the {why}"));
        if vsock_required(vmm, accel) {
            return Err(fail(
                &vm,
                "on a CI runner a VMM with a socket device carries the control frames over vsock",
                "vsock",
                &why,
            ));
        }
        return Ok(());
    };
    report::text("[xtask] control: frames over vsock, strangers checked");
    let power_off = Request::Shutdown.encode(1);
    let mut wrong = secret;
    wrong[SECRET_LEN - 1] ^= 1;
    let strangers = [
        ("no secret", power_off.repeat(3)),
        ("a wrong secret", [&wrong[..], &power_off].concat()),
        (
            "half the secret, then nothing",
            secret[..SECRET_LEN / 2].to_vec(),
        ),
    ];
    for (what, first) in &strangers {
        let (reader, writer) =
            connect(v, first).map_err(|e| format!("cannot connect to the vsock: {e}"))?;
        let (tx, got) = mpsc::sync_channel(EVENTS);
        thread::spawn(move || read_frames(reader, &tx, None));
        // A reset ends the reader, which got nothing: no hello, no reply.
        match got.recv_timeout(Duration::from_secs(10)) {
            Ok(Event::Disconnected(_)) => {}
            other => {
                return Err(fail(
                    &vm,
                    &format!("a vsock connection with {what} is reset and gets nothing"),
                    "the connection reset, nothing received",
                    &format!("{other:?}"),
                ));
            }
        }
        drop(writer);
    }
    vm.attach(vmm)?;
    match vm.call(&Request::List)? {
        (Message::Done { .. }, _) => {}
        (other, _) => {
            return Err(fail(
                &vm,
                "the host's connection is answered after the strangers",
                "a reply to `list`",
                &format!("{other:?}"),
            ));
        }
    }
    let counted = format!(
        "refused a connection without the secret ({} so far)",
        strangers.len()
    );
    // Each refusal is also audited (design D18 of `add-cell-hierarchy`):
    // folded per second, the counts of the records add up to the refusals.
    let audited = |vm: &Vm| -> u32 {
        vm.audit
            .iter()
            .filter(|r| r.kind == rhizo_control::audit::Kind::Auth)
            .map(|r| r.count)
            .sum()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while (!String::from_utf8_lossy(&vm.console).contains(&counted)
        || audited(&vm) < strangers.len() as u32)
        && Instant::now() < deadline
    {
        match vm.next(Duration::from_millis(100)) {
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Frame(f)) => vm.keep_audit(&f),
            _ => {}
        }
    }
    if audited(&vm) != strangers.len() as u32 {
        return Err(fail(
            &vm,
            "the kernel audits each refused connection",
            &format!("`auth-refused` records counting {}", strangers.len()),
            &format!("{:?}", vm.audit),
        ));
    }
    if !String::from_utf8_lossy(&vm.console).contains(&counted) {
        return Err(fail(
            &vm,
            "the kernel counts and reports each refusal",
            &counted,
            "",
        ));
    }
    let hex: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    if String::from_utf8_lossy(&vm.console).contains(&hex) {
        return Err(fail(
            &vm,
            "the secret never reaches the console text",
            "no secret line",
            "",
        ));
    }
    vm.shutdown();
    Ok(())
}

/// The CRC-32C a snapshot or a bundle ends in, as the audit log writes it.
fn crc_of(bytes: &[u8]) -> String {
    let crc = bytes.last_chunk().copied().unwrap_or_default();
    format!("{:08x}", u32::from_le_bytes(crc))
}

/// The bytes the kernel sends for `request`, made for the host's end of a
/// transfer, and that end; or why it refused, no connection made.
fn saved_by(
    vm: &mut Vm,
    vmm: Vmm,
    request: impl FnOnce(rhizo_control::Host) -> Request,
) -> Result<Result<(Vec<u8>, rhizo_control::Host, Body)>> {
    let transfer = Transfer::new(vmm)?;
    let host = transfer.host;
    let id = vm.submit(&request(host))?;
    let mut bytes = None;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if bytes.is_none()
            && let Some(stream) = transfer.admit()?
        {
            let most = u64::from(vmm::DEFAULT_MEMORY_MIB) << 20;
            bytes = Some(receive(&stream, most, STALL_WAIT)?);
        }
        match vm.next(Duration::from_millis(5)) {
            Some(Event::Frame(f)) if f.id == id => {
                return match (Message::decode(&f), bytes) {
                    (Ok(Message::Done { body, .. }), Some(bytes)) => Ok(Ok((bytes, host, body))),
                    (Ok(Message::Failed { message, .. }), None) => {
                        Ok(Err(String::from_utf8_lossy(&message).into_owned()))
                    }
                    (reply, bytes) => {
                        let n = bytes.map_or(0, |b| b.len());
                        Err(format!("{n} bytes came, and the reply {reply:?}"))
                    }
                };
            }
            Some(Event::Frame(f)) => vm.keep_audit(&f),
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Exited) => return Err("the VM ended".into()),
            _ if Instant::now() > deadline => return Err("no reply in 60 s".into()),
            _ => {}
        }
    }
}

/// The details of the records of `kind` that came since the last call.
fn records_of(vm: &mut Vm, kind: rhizo_control::audit::Kind) -> Result<Vec<String>> {
    // A record made as a request fails leaves after its reply.
    done(vm, &Request::Stats)?;
    let records = std::mem::take(&mut vm.audit).into_iter();
    Ok(records
        .filter(|r| r.kind == kind)
        .map(|r| String::from_utf8_lossy(&r.detail).into_owned())
        .collect())
}

/// Spec `control-plane`, "The kernel's record of a save" and "The save
/// right of a scope" (change `record-saves-in-the-kernel`): a save of each
/// kind leaves one record with the size and CRC-32C of the bytes received;
/// one cut halfway, or refused by its listener, a second one with what may
/// have left; and a scope without the save right gets no byte of any,
/// while it still drives its cells.
fn saves_are_recorded(vmm: Vmm, accel: Accel, kernel: &Path) -> Result {
    use rhizo_control::audit::Kind;
    type Save = fn(u32, rhizo_control::Host, u64) -> Request;
    let whole = |cell, host, track, since| Request::Save {
        cell,
        host,
        track,
        since,
    };
    // Each with its name in the record; the diff's base is the one before.
    let kinds: [(&str, Save); 6] = [
        ("save", |cell, host, _| Request::Save {
            cell,
            host,
            track: false,
            since: None,
        }),
        ("save --with-views", |cell, host, _| Request::SaveViews {
            cell,
            host,
        }),
        ("save --tree", |cell, host, _| Request::SaveTree {
            cell,
            host,
        }),
        ("save --track", |cell, host, _| Request::Save {
            cell,
            host,
            track: true,
            since: None,
        }),
        ("save --since", |cell, host, id| Request::Save {
            cell,
            host,
            track: false,
            since: Some(id),
        }),
        ("save --track --since", |cell, host, id| Request::Save {
            cell,
            host,
            track: true,
            since: Some(id),
        }),
    ];
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let vm = &mut Vm::start(vmm, kernel, opts, Stdio::null())?;
    let run = |vm: &mut Vm, parent: u32| -> Result<u32> {
        let request = Request::Run(Run {
            image: b"ballast".to_vec(),
            argv: [&b"ballast"[..], b"await"].map(<[u8]>::to_vec).to_vec(),
            placement: Placement {
                parent,
                limits: rhizo_control::Limits {
                    memory: if parent == 0 { 64 << 20 } else { 16 << 20 },
                    cpu_ns: u64::MAX,
                    sockets: 0,
                    cells: if parent == 0 { 8 } else { 0 },
                },
                ..Placement::root()
            },
            ..Run::default()
        });
        let (Body::Cell(cell), _) = done(vm, &request)? else {
            return Err("`run` names no cell".into());
        };
        // Until it filled its memory.
        let watch = vm.submit(&Request::Output(cell))?;
        let mut said = Vec::new();
        while !String::from_utf8_lossy(&said).contains("filled") {
            match vm.next(Duration::from_secs(60)) {
                Some(Event::Frame(f)) if f.id == watch => {
                    if let Ok(Message::Output { data, .. }) = Message::decode(&f) {
                        said.extend(data);
                    }
                }
                Some(Event::Frame(f)) => vm.keep_audit(&f),
                Some(Event::Text(t)) => vm.console.extend(t),
                other => return Err(format!("`ballast` did not fill its memory: {other:?}")),
            }
        }
        let cells = Vec::from([cell]);
        done(vm, &Request::Unwatch { id: watch, cells })?;
        Ok(cell)
    };
    let top = run(vm, 0)?;
    let cell = run(vm, top)?;
    done(vm, &Request::Suspend(cell))?;
    records_of(vm, Kind::Saved)?;

    let scoped = |save, request| Request::Scoped {
        root: top,
        save,
        request: Box::new(request),
    };
    for scope in [false, true] {
        let mut base = 0;
        for (name, request) in kinds {
            let made = |host| match (request(cell, host, base), scope) {
                (request, true) => scoped(true, request),
                (request, false) => request,
            };
            let (bytes, to, body) = saved_by(vm, vmm, made)??;
            if let Body::Saved { export_id, .. } = body {
                base = export_id;
            }
            let [a, b, c, d] = to.ip;
            let expected = format!(
                "{name} of cell {cell}, {} bytes, crc {}, to {a}.{b}.{c}.{d}:{}{}",
                bytes.len(),
                crc_of(&bytes),
                to.port,
                match scope {
                    true => format!(", scoped to cell {top}"),
                    false => String::new(),
                }
            );
            let found = records_of(vm, Kind::Saved)?;
            if found != [expected.clone()] {
                return Err(format!("expected {expected:?}, found {found:?}"));
            }
        }
    }

    // A listener that takes some bytes and closes, and one that is gone.
    let transfer = Transfer::new(vmm)?;
    let id = vm.submit(&whole(cell, transfer.host, false, None))?;
    let mut stream = transfer.accept()?;
    stream
        .read_exact(&mut [0; 64 << 10])
        .map_err(|e| format!("the first bytes of a save: {e}"))?;
    drop(stream);
    let gone = Transfer::new(vmm)?.host;
    let second = vm.submit(&whole(cell, gone, false, None))?;
    for id in [id, second] {
        let reply = loop {
            match vm.next(Duration::from_secs(60)) {
                Some(Event::Frame(f)) if f.id == id => break Message::decode(&f),
                Some(Event::Frame(f)) => vm.keep_audit(&f),
                Some(Event::Text(t)) => vm.console.extend(t),
                other => return Err(format!("no reply to a save cut: {other:?}")),
            }
        };
        if !matches!(reply, Ok(Message::Failed { .. })) {
            return Err(format!("a save cut is a failed one, not {reply:?}"));
        }
    }
    let found = records_of(vm, Kind::Saved)?;
    let left = |record: &str| -> Option<(u64, u64)> {
        let rest = record.strip_prefix(&format!("save of cell {cell} cut: at most "))?;
        let (left, rest) = rest.split_once(" of ")?;
        Some((left.parse().ok()?, rest.split_once(' ')?.0.parse().ok()?))
    };
    match &found[..] {
        [first, cut, second, none]
            if first.starts_with("save of ")
                && second.starts_with("save of ")
                && left(cut).is_some_and(|(n, of)| (64 << 10..of).contains(&n))
                && left(none).is_some_and(|(n, _)| n == 0) => {}
        _ => return Err(format!("a save cut halfway, then one refused: {found:?}")),
    }

    // Without the save right: a suspended cell, then a template. Like
    // refusals of a second share a record, whose count says how many.
    let refused = |vm: &mut Vm, (_, request): (&str, Save)| -> Result {
        match saved_by(vm, vmm, |host| scoped(false, request(cell, host, 1)))? {
            Err(why) if why.contains("may not save") => Ok(()),
            got => {
                let got = got.map(|(bytes, ..)| bytes.len());
                Err(format!("a save by a scope without the save right: {got:?}"))
            }
        }
    };
    let audited = |vm: &mut Vm, expected: [(&str, u32); 3]| -> Result {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            done(vm, &Request::Stats)?;
            let found = expected.map(|(name, _)| {
                let start = format!("{name} cell {cell}, scoped to cell {top}: ");
                let of = |r: &&rhizo_control::audit::Record| {
                    r.kind == Kind::Scope && r.detail.starts_with(start.as_bytes())
                };
                (name, vm.audit.iter().filter(of).map(|r| r.count).sum())
            });
            if found == expected {
                vm.audit.clear();
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("expected refusals {expected:?}, found {found:?}"));
            }
            thread::sleep(Duration::from_millis(100));
        }
    };
    vm.audit.clear();
    for kind in kinds {
        refused(vm, kind)?;
    }
    audited(
        vm,
        [("save", 4), ("save --with-views", 1), ("save --tree", 1)],
    )?;
    // Nor does a scope open or feed a published connection, its own cells'
    // neither (design D3 of `publish-ports`).
    for request in [
        Request::Connect { cell, port: 80 },
        Request::Bytes {
            connection: 1,
            piece: rhizo_control::Piece {
                taken: 0,
                end: rhizo_control::End::Open,
                data: b"x".to_vec(),
            },
        },
    ] {
        match vm.call(&scoped(true, request))? {
            (
                Message::Failed {
                    error: rhizo_control::Error::Denied,
                    ..
                },
                _,
            ) => {}
            (got, _) => return Err(format!("a scoped published connection: {got:?}")),
        }
    }
    vm.audit.clear();
    done(vm, &scoped(false, Request::Resume(cell)))?;
    done(vm, &scoped(false, Request::Output(cell)))?;
    done(vm, &scoped(false, Request::Freeze(cell)))?;
    refused(vm, kinds[0])?;
    audited(
        vm,
        [("save", 1), ("save --with-views", 0), ("save --tree", 0)],
    )?;
    // With it, the template too.
    let (bytes, ..) = saved_by(vm, vmm, |host| scoped(true, kinds[0].1(cell, host, 0)))??;
    let found = records_of(vm, Kind::Saved)?;
    if !matches!(&found[..], [r] if r.contains(&format!("crc {}, ", crc_of(&bytes)))) {
        return Err(format!("the save of a template: {found:?}"));
    }
    volumes_are_the_hosts(vm, cell, scoped)
}

/// Spec `control-plane`, "Giving a cell a volume": a scoped client lists,
/// makes, removes and gives none, and each refusal is audited.
fn volumes_are_the_hosts(
    vm: &mut Vm,
    cell: u32,
    scoped: impl Fn(bool, Request) -> Request,
) -> Result {
    use rhizo_control::audit::Kind;
    vm.audit.clear();
    let requests = [
        Request::Volumes,
        Request::VolumeCreate {
            name: b"data".to_vec(),
            shape: rhizo_control::VolumeShape::default(),
        },
        Request::VolumeRemove(b"data".to_vec()),
        Request::Grant {
            to: cell,
            object: rhizo_control::Grantable::Volume {
                name: b"data".to_vec(),
                at: b"/data".to_vec(),
            },
            rights: rhizo_control::rights::READ,
            label: b"data".to_vec(),
        },
    ];
    let asked = requests.len() as u32;
    for request in requests {
        match vm.call(&scoped(true, request))? {
            (
                Message::Failed {
                    error: rhizo_control::Error::Denied,
                    ..
                },
                _,
            ) => {}
            (got, _) => return Err(format!("volumes for a scope: {got:?}")),
        }
    }
    // Some may share a record, which comes once its second is over.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        done(vm, &Request::Stats)?;
        let of = |r: &&rhizo_control::audit::Record| r.kind == Kind::Scope;
        let found: u32 = vm.audit.iter().filter(of).map(|r| r.count).sum();
        if found == asked {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("{asked} refusals about volumes, {found} audited"));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// The host's end of a vsock connection, read here and only when asked: a
/// host that may stop reading.
struct Slow {
    reader: Box<dyn Read + Send>,
    decoder: Decoder,
}

impl Slow {
    /// Connects `vm`'s requests and their replies to `on`.
    fn connect(vm: &Vm, on: vmm::Vsock, secret: &[u8]) -> Result<Self> {
        let (reader, writer) = connect(on, secret).map_err(|e| format!("the vsock: {e}"))?;
        *vm.stdin.0.lock().unwrap_or_else(|e| e.into_inner()) = writer;
        Ok(Self {
            reader,
            decoder: Decoder::new(),
        })
    }

    /// The next message, and the request it answers.
    fn next(&mut self) -> Result<(u32, Message)> {
        let mut byte = [0];
        loop {
            self.reader
                .read_exact(&mut byte)
                .map_err(|e| format!("the vsock connection is gone: {e}"))?;
            if let Some(Item::Frame(f)) = self.decoder.push(byte[0]) {
                let message = Message::decode(&f).map_err(|e| e.as_str().to_string())?;
                return Ok((f.id, message));
            }
        }
    }

    /// The reply to request `id`, past what comes before it.
    fn reply(&mut self, id: u32) -> Result<Message> {
        loop {
            match self.next()? {
                (_, Message::Output { .. } | Message::Ended { .. }) => {}
                (of, message) if of == id => return Ok(message),
                _ => {}
            }
        }
    }

    /// Fills the way from the kernel to the host, which reads no more after
    /// this: the output of cells ([`loud`](Self::loud)) is asked for, and
    /// read until the head of the last cell's frame. The kernel queues a
    /// cell's output, 1 MiB in one frame, after the requests that came with
    /// the one for it: a save sent before that head came could be served
    /// with nothing queued yet.
    fn fill(&mut self, vm: &mut Vm) -> Result {
        let mut head = Vec::new();
        for cell in self.loud(vm)? {
            let data = Vec::new();
            head = Message::Output { cell, data }.encode(vm.submit(&Request::Output(cell))?);
        }
        // Magic, version, kind and identifier, then the length.
        let mut read = [0; 12];
        loop {
            for byte in &mut read {
                self.reader
                    .read_exact(std::slice::from_mut(byte))
                    .map_err(|e| format!("the vsock connection is gone: {e}"))?;
                self.decoder.push(*byte);
            }
            if read[..8] == head[..8] {
                return Ok(());
            }
            if self.decoder.in_frame() {
                self.next()?;
            }
        }
    }

    /// Starts three cells that print 1 MiB each, all the kernel keeps of
    /// one, and returns them once they ended: past what the sockets
    /// between the kernel and the host hold, and under the 4 MiB that end
    /// the connection.
    fn loud(&mut self, vm: &mut Vm) -> Result<[u32; 3]> {
        let mut loud = [0; 3];
        for cell in &mut loud {
            *cell = self.started(vm, "spill", &["spill", "16"])?;
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let id = vm.submit(&Request::List)?;
            let Message::Done {
                body: Body::List(rows),
                ..
            } = self.reply(id)?
            else {
                return Err("`list` has no rows".into());
            };
            let ended =
                |c: &&rhizo_control::CellInfo| loud.contains(&c.id) && c.state == State::Exited(0);
            if rows.iter().filter(ended).count() == loud.len() {
                return Ok(loud);
            }
            if Instant::now() > deadline {
                return Err(format!("`spill` did not end: {rows:?}"));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn started(&mut self, vm: &mut Vm, image: &str, args: &[&str]) -> Result<u32> {
        let id = vm.submit(&Request::Run(Run {
            image: image.into(),
            argv: args.iter().map(|a| a.as_bytes().to_vec()).collect(),
            files: vec![(b"/spill".to_vec(), vec![b'x'; 64 << 10])],
            ..Run::default()
        }))?;
        match self.reply(id)? {
            Message::Done {
                body: Body::Cell(cell),
                ..
            } => Ok(cell),
            other => Err(format!("`run {image}`: {other:?}")),
        }
    }
}

/// Spec `control-plane`, "No save goes unrecorded": the host stops
/// reading its vsock connection and what cells print fills the kernel's
/// queue, so a save's record could not leave: the save is refused within
/// the time the kernel waits, the next one sooner, their listener gets no
/// connection, and the same save goes once the host reads. A host that goes
/// away in the middle of the wait gets no save either, and the kernel
/// answers the next one. A serial line holds nothing back: nothing to
/// check there, which is said, and a failure where vsock has to be.
fn no_save_goes_unrecorded(vmm: Vmm, accel: Accel, kernel: &Path) -> Result {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::boot(vmm, kernel, opts, Stdio::null())?;
    let (Some(on), Some(secret)) = (vm.vsock, vm.secret()) else {
        if vsock_required(vmm, accel) {
            return Err(format!(
                "no vsock on a CI runner that has it: {}",
                vm.channel
            ));
        }
        report::text(
            "[xtask] control: SKIPPED a save while the host reads nothing: it needs a vsock",
        );
        vm.shutdown();
        return Ok(());
    };
    let mut host = Slow::connect(&vm, on, &secret)?;
    let cell = host.started(&mut vm, "idle", &["idle"])?;
    let id = vm.submit(&Request::Suspend(cell))?;
    match host.reply(id)? {
        Message::Done { .. } => {}
        other => return Err(format!("`suspend`: {other:?}")),
    }
    let save = |host| Request::Save {
        cell,
        host,
        track: false,
        since: None,
    };
    let transfer = Transfer::new(vmm)?;
    host.fill(&mut vm)?;
    let ids = [
        vm.submit(&save(transfer.host))?,
        vm.submit(&save(transfer.host))?,
    ];
    // Nobody reads for longer than the kernel waits.
    thread::sleep(Duration::from_secs(4));
    let mut waited = [Duration::ZERO; 2];
    for (id, waited) in ids.into_iter().zip(&mut waited) {
        match host.reply(id)? {
            Message::Failed { message, ns, .. }
                if message.starts_with(b"the audit log is full") =>
            {
                *waited = Duration::from_nanos(ns);
            }
            other => return Err(format!("a save while nobody reads its record: {other:?}")),
        }
    }
    if waited[0] > Duration::from_secs(2) || waited[1] > Duration::from_millis(500) {
        return Err(format!(
            "the kernel stood still for {waited:?}, not 1 s and 10 ms"
        ));
    }
    if transfer.admit()?.is_some() {
        return Err("a save refused for its record connected".into());
    }
    let to = transfer.host;
    let received = transfer.receive(u64::from(vmm::DEFAULT_MEMORY_MIB) << 20);
    let id = vm.submit(&save(to))?;
    match host.reply(id)? {
        Message::Done {
            body: Body::Bytes(n),
            ..
        } => {
            let bytes = received.join().map_err(|_| "the transfer panicked")??;
            if bytes.len() as u64 != n {
                return Err(format!("{} of {n} bytes of the save came", bytes.len()));
            }
        }
        other => return Err(format!("the same save once the host reads: {other:?}")),
    }

    // The host goes away while the kernel waits for it.
    let transfer = Transfer::new(vmm)?;
    host.fill(&mut vm)?;
    vm.submit(&save(transfer.host))?;
    thread::sleep(Duration::from_millis(300));
    // Both halves of the connection: `vm` holds the one it writes to.
    *vm.stdin.0.lock().unwrap_or_else(|e| e.into_inner()) = Box::new(std::io::sink());
    drop(host);
    let t0 = Instant::now();
    let mut host = Slow::connect(&vm, on, &secret)?;
    let id = vm.submit(&Request::List)?;
    match host.reply(id)? {
        Message::Done { .. } => {}
        other => return Err(format!("`list` after the host came back: {other:?}")),
    }
    let back = t0.elapsed();
    if transfer.admit()?.is_some() {
        return Err("a save whose host went away connected".into());
    }
    report::text(&format!(
        "[xtask] control: saves refused while the host reads nothing, after {waited:?}; a host \
         that went away was answered {back:?} after it came back"
    ));
    vm.shutdown();
    Ok(())
}

/// Cells that print, and an audit log that cannot be written, do not take the
/// VM in `state` away from its operator ([`answers_past_output`],
/// [`answers_past_a_stuck_log`]). Over a serial line, not `over_vsock`, four
/// cells that print do (issue #693): that case is skipped there, which is
/// said. On a CI runner with KVM the step fails without a vsock
/// ([`vsock_required`]).
fn operator_keeps_the_way(
    state: &Path,
    over_vsock: bool,
    must: &dyn Fn(bool, &str, &str) -> Result,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    for (cells, serving) in [
        (1, Serving::Freely),
        (4, Serving::Freely),
        (1, Serving::Slowly),
        (1, Serving::Stopped),
    ] {
        if cells > 1 && !over_vsock {
            report::text(
                "[xtask] control: SKIPPED 4 cells that print over a serial line: they hold up \
                 the operator (issue #693)",
            );
            continue;
        }
        let answered = answers_past_output(state, cells, serving);
        let (Ok(said) | Err(said)) = &answered;
        report::text(&format!("[xtask] control: {said}"));
        must(
            answered.is_ok(),
            &format!("cells that print leave room for others and the operator: {said}"),
            "the end of every cell, and a reply to `list`",
        )?;
    }
    let ended = || {
        let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
        console.contains("[rhizo] the connection to the kernel ended")
    };
    must(
        !ended(),
        "cells that print do not end the connection to the kernel",
        "the same connection all along",
    )?;
    let answered = answers_past_a_stuck_log(state, over_vsock);
    report::text(&format!(
        "[xtask] control: the audit log stuck: {answered:?}, connection ended: {}",
        ended()
    ));
    must(
        answered.as_ref().is_ok_and(|a| (a.0 > 0) == over_vsock) && ended() == over_vsock,
        &format!("requests are answered after the server read nothing: {answered:?}"),
        "one answer to each request, over vsock some an error as the connection ended, and a \
         reply to one made after",
    )?;
    ok(&["ps"])?;
    must(
        !over_vsock || ok(&["audit", "tail"])?.contains("host reconnected"),
        "the audit log says that the server connected again",
        "a `reconnected` record in `rhizo audit tail`",
    )
}

/// The median time of 200 `list`s to the server of the VM in `state`.
fn list_time(state: &Path) -> Result<Duration> {
    let mut client = UnixStream::connect(socket_in(state)).map_err(|e| e.to_string())?;
    let mut times = Vec::new();
    for id in 1..=200 {
        let t0 = Instant::now();
        client
            .write_all(&Request::List.encode(id))
            .map_err(|e| e.to_string())?;
        read_reply(&mut client, id)?;
        times.push(t0.elapsed());
    }
    times.sort_unstable();
    Ok(times[times.len() / 2])
}

/// How the background server runs while cells print.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Serving {
    /// As ever.
    Freely,
    /// For 5 ms of every 25.
    Slowly,
    /// Not at all for 2 s.
    Stopped,
}

/// Spec `control-plane`, "Cells cannot fill the way to the host": `cells`
/// cells print without pause for a second, each watched by a client, while
/// the background server of the VM in `state` runs as `serving` says. Every
/// client gets its cell's end, another cell's output comes meanwhile, and
/// `list` is answered after. It bites on Firecracker: an emulated CPU prints
/// too slowly to fill the kernel's queue before the host has read it.
fn answers_past_output(state: &Path, cells: usize, serving: Serving) -> Result<String> {
    let pid = server_pid(state)?;
    let signal = |signal| {
        // SAFETY: a signal to one process, the server this step started.
        unsafe { libc::kill(pid, signal) };
    };
    // Watches the cell it starts: its output, once it ended.
    let watch = |image: &str, args: &[&str]| {
        let run = Request::Run(Run {
            image: image.into(),
            argv: args.iter().map(|a| Vec::from(*a)).collect(),
            files: vec![(b"/spill".to_vec(), vec![b'x'; 64 << 10])],
            watch: true,
            ..Run::default()
        });
        let client = UnixStream::connect(socket_in(state));
        thread::spawn(move || -> Result<(usize, Duration)> {
            let t0 = Instant::now();
            let mut client = client.map_err(|e| e.to_string())?;
            client
                .write_all(&run.encode(1))
                .map_err(|e| e.to_string())?;
            let _ = client.set_read_timeout(Some(Duration::from_secs(30)));
            let mut client = stdio::BufReader::new(client);
            let (mut decoder, mut byte, mut got) = (Decoder::any_version(), [0], 0);
            loop {
                let read = client.read_exact(&mut byte);
                read.map_err(|e| format!("{got} bytes, then {e}"))?;
                if let Some(Item::Frame(f)) = decoder.push(byte[0]) {
                    match Message::decode(&f) {
                        Ok(Message::Done { .. }) => {}
                        Ok(Message::Output { data, .. }) => got += data.len(),
                        Ok(Message::Ended { .. }) => return Ok((got, t0.elapsed())),
                        other => return Err(format!("{got} bytes, then {other:?}")),
                    }
                }
            }
        })
    };
    let loud: Vec<_> = (0..cells)
        .map(|_| watch("spill", &["spill", "1", "second"]))
        .collect();
    thread::sleep(Duration::from_millis(100));
    let quiet = watch("hello", &["hello"]);
    match serving {
        Serving::Freely => {}
        Serving::Slowly => {
            for _ in 0..80 {
                signal(libc::SIGSTOP);
                thread::sleep(Duration::from_millis(20));
                signal(libc::SIGCONT);
                thread::sleep(Duration::from_millis(5));
            }
        }
        Serving::Stopped => {
            signal(libc::SIGSTOP);
            thread::sleep(Duration::from_secs(2));
            signal(libc::SIGCONT);
        }
    }
    let end = |client: thread::JoinHandle<Result<(usize, Duration)>>| {
        client.join().map_err(|_| "a client panicked")?
    };
    let quiet = end(quiet);
    let loud: Vec<_> = loud.into_iter().map(end).collect();
    let t0 = Instant::now();
    let mut client = UnixStream::connect(socket_in(state)).map_err(|e| e.to_string())?;
    client
        .write_all(&Request::List.encode(1))
        .map_err(|e| e.to_string())?;
    let list = read_reply(&mut client, 1).map(|_| t0.elapsed());
    let said = format!(
        "{cells} cells print, server {serving:?}: (bytes, end) of each {loud:?}, of a quiet cell \
         {quiet:?}; `list` answered in {list:?}"
    );
    let heard = quiet.as_ref().is_ok_and(|&(bytes, _)| bytes > 0);
    match heard && list.is_ok() && loud.iter().all(|l| l.is_ok()) {
        true => Ok(said),
        false => Err(said),
    }
}

/// The frames a client of `rhizo up`'s socket reads.
struct Frames(stdio::BufReader<UnixStream>, Decoder);

impl Frames {
    /// The next one within `wait`, and the request it answers.
    fn within(&mut self, wait: Duration) -> Result<Option<(u32, Message)>> {
        let mut byte = [0];
        let _ = self.0.get_ref().set_read_timeout(Some(wait));
        loop {
            match self.0.read_exact(&mut byte) {
                Err(e) if e.kind() == stdio::ErrorKind::WouldBlock => return Ok(None),
                read => read.map_err(|e| format!("no more from the server: {e}"))?,
            }
            if let Some(Item::Frame(f)) = self.1.push(byte[0]) {
                let message = Message::decode(&f).map_err(|e| e.as_str().to_string())?;
                return Ok(Some((f.id, message)));
            }
        }
    }

    /// The next one within a minute.
    fn next(&mut self) -> Result<(u32, Message)> {
        let next = self.within(Duration::from_secs(60))?;
        next.ok_or_else(|| "nothing from the server for a minute".into())
    }
}

/// The process of the background server of the VM in `state`.
fn server_pid(state: &Path) -> Result<i32> {
    let info = std::fs::read_to_string(state.join("state")).map_err(|e| e.to_string())?;
    let pid = info.lines().find_map(|l| l.strip_prefix("pid="));
    pid.and_then(|p| p.parse().ok())
        .ok_or_else(|| "the state names no server".into())
}

/// A client of the socket at `path`, none of whose writes waits longer than
/// `wait` for the server to read.
fn client(path: &Path, wait: Duration) -> Result<UnixStream> {
    let stream = UnixStream::connect(path).map_err(|e| e.to_string())?;
    let limited = stream.set_write_timeout(Some(wait));
    limited.map(|()| stream).map_err(|e| e.to_string())
}

/// Spec `control-plane`, "The server connects again": the audit log of the VM
/// in `state` cannot be written (its lock is taken), so the server reads no
/// more from the kernel. With `ends`, a client then asks for lists until one
/// is refused for want of a connection: their replies filled the kernel's
/// queue and all there is before it, and the kernel ended the connection.
/// Without (a serial line, which only waits), it asks for 512 KiB of them.
/// Once the log can be written each request gets one answer, and so does one
/// made after. Returns how many got an error, and what happened in figures.
fn answers_past_a_stuck_log(state: &Path, ends: bool) -> Result<(usize, String)> {
    let server = server_pid(state)?.to_string();
    let stream = client(&socket_in(state), Duration::from_secs(60))?;
    let mut to = stream.try_clone().map_err(|e| e.to_string())?;
    let mut frames = Frames(stdio::BufReader::new(stream), Decoder::any_version());
    let mut ask = |request: &Request, ids: std::ops::Range<u32>| {
        let all: Vec<u8> = ids.flat_map(|id| request.encode(id)).collect();
        to.write_all(&all)
            .map_err(|e| format!("the server takes no more requests: {e}"))
    };
    let run = Request::Run(Run {
        image: b"idle".to_vec(),
        argv: vec![b"idle".to_vec()],
        ..Run::default()
    });
    for id in 1..17 {
        ask(&run, id..id + 1)?;
        match frames.next()? {
            (_, Message::Done { .. }) => {}
            other => return Err(format!("`run idle`: {other:?}")),
        }
    }
    ask(&Request::List, 17..18)?;
    let list = frames.next()?.1.encode(17).len();

    let log = std::fs::File::open(state.join("audit/lock")).map_err(|e| e.to_string())?;
    log.lock().map_err(|e| e.to_string())?;
    // The record of this start is what the server waits to write. Only then
    // does it surely read no more: the kernel sends the replies to all it was
    // asked at once before their records.
    ask(&run, 18..19)?;
    let waits = |line: &str| line.contains("-> FLOCK") && line.split(' ').any(|w| w == server);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !std::fs::read_to_string("/proc/locks")
        .map_err(|e| e.to_string())?
        .lines()
        .any(waits)
    {
        if Instant::now() > deadline {
            return Err("the server does not wait for the audit log's lock".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    let mut left = std::collections::HashSet::from([18]);
    let (mut next, mut failed) = (19, 0);
    let mut answer = |left: &mut std::collections::HashSet<u32>, id, message: Message| {
        failed += usize::from(matches!(message, Message::Failed { .. }));
        match left.remove(&id) {
            true => Ok(failed),
            false => Err(format!("request {id} answered twice: {message:?}")),
        }
    };
    let mut refused = 0;
    while refused == 0 && (ends || (next as usize - 19) * list < 512 << 10) {
        if Instant::now() > deadline + Duration::from_secs(60) {
            let asked = left.len() * list;
            return Err(format!("{asked} bytes of replies did not end it"));
        }
        ask(&Request::List, next..next + 100)?;
        left.extend(next..next + 100);
        next += 100;
        while let Some((id, message)) = frames.within(Duration::from_millis(20))? {
            refused = answer(&mut left, id, message)?;
        }
    }
    drop(log);
    let t0 = Instant::now();
    while !left.is_empty() {
        let (id, message) = frames
            .next()
            .map_err(|e| format!("{} of {next} not answered: {e}", left.len()))?;
        refused = answer(&mut left, id, message)?;
    }
    let said = format!(
        "{} requests, {} KiB of replies asked for, {refused} errors, the last answer {:?} after \
         the log could be written",
        next - 18,
        ((next as usize - 19) * list) >> 10,
        t0.elapsed()
    );
    loop {
        ask(&Request::List, next..next + 1)?;
        match frames.next()? {
            (of, Message::Done { .. }) if of == next => return Ok((refused, said)),
            // Not connected again yet.
            (of, Message::Failed { .. })
                if of == next && ends && t0.elapsed() < Duration::from_secs(60) =>
            {
                thread::sleep(Duration::from_millis(20));
            }
            other => return Err(format!("`list` {next} once connected again: {other:?}")),
        }
        next += 1;
    }
}

/// What the background server of the VM in `state` started beside its own
/// threads: TCP listeners of its own, children, and builds, which its log
/// tells of.
fn server_starts(state: &Path) -> Result<String> {
    let read = |path: &Path| {
        std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    let info = read(&state.join("state"))?;
    let pid = info.lines().find_map(|l| l.strip_prefix("pid="));
    let proc = Path::new("/proc").join(pid.ok_or("the state names no server")?);
    let mut sockets = Vec::new();
    let fds = std::fs::read_dir(proc.join("fd")).map_err(|e| e.to_string())?;
    for fd in fds.flatten() {
        let to = std::fs::read_link(fd.path()).unwrap_or_default();
        let inode = to.to_str().and_then(|t| t.strip_prefix("socket:["));
        sockets.extend(inode.map(|i| i.trim_end_matches(']').to_string()));
    }
    // Fields 4 and 10: the state (0A: listening) and the inode.
    let listeners = read(Path::new("/proc/net/tcp"))?
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .filter(|f| {
            f.get(3) == Some(&"0A") && f.get(9).is_some_and(|i| sockets.contains(&i.to_string()))
        })
        .count();
    let children = children(&proc)?;
    let built = read(&state.join("server.log"))?.contains("Finished `");
    Ok(format!(
        "{}, {children} child{}, {}",
        match listeners {
            0 => "no listener".into(),
            n => format!("{n} listeners"),
        },
        if children == 1 { "" } else { "ren" },
        if built { "cargo ran" } else { "nothing built" }
    ))
}

/// The number of children of the process at `proc` (`/proc/PID`). Each is
/// listed under one of its threads, and passes to another when that one
/// ends: what was read counts only if every thread is still there after.
fn children(proc: &Path) -> Result<usize> {
    let task = proc.join("task");
    let gone = |e| format!("cannot read {}: {e}", task.display());
    let mut why = String::new();
    for _ in 0..1000 {
        let threads: Vec<PathBuf> = std::fs::read_dir(&task)
            .map_err(gone)?
            .map(|t| Ok(t?.path()))
            .collect::<std::io::Result<_>>()
            .map_err(gone)?;
        let count = threads.iter().try_fold(0, |n, thread| {
            let children = std::fs::read_to_string(thread.join("children"))?;
            Ok::<_, std::io::Error>(n + children.split_whitespace().count())
        });
        match count {
            Ok(n) if threads.iter().all(|t| t.exists()) => return Ok(n),
            Ok(_) => why = "its threads keep ending".into(),
            Err(e) => why = e.to_string(),
        }
    }
    Err(format!(
        "cannot read the children of {}: {why}",
        proc.display()
    ))
}

/// Kills the background server of the VM in `state` with SIGKILL, and says
/// whether its VMM ended too, within ten seconds.
fn vmm_ends_with_its_server(state: &Path) -> Result<bool> {
    let info = std::fs::read_to_string(state.join("state")).map_err(|e| e.to_string())?;
    let pid = |key: &str| -> Result<i32> {
        let value = info.lines().find_map(|l| l.strip_prefix(key));
        let pid = value.and_then(|v| v.parse().ok()).filter(|&p| p > 1);
        pid.ok_or_else(|| format!("the state has no `{key}`: {info}"))
    };
    let (server, vmm) = (pid("pid=")?, pid("vmm_pid=")?);
    // SAFETY: a signal to one process, the server this step started.
    unsafe { libc::kill(server, libc::SIGKILL) };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // Ended, whether or not anyone waited for it (`Z`), and with it every
        // thread: until the last one its files are open, the store's among
        // them, which is locked.
        let stat = std::fs::read_to_string(format!("/proc/{vmm}/stat"));
        let threads = std::fs::read_dir(format!("/proc/{vmm}/task")).map_or(0, Iterator::count);
        if threads > 1 || stat.is_ok_and(|s| !s.contains(") Z ")) {
            if Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            // SAFETY: a signal to one process, the VMM that server started.
            unsafe { libc::kill(vmm, libc::SIGKILL) };
            return Ok(false);
        }
        return Ok(true);
    }
}

/// Builds the `rhizo` tool (debug) and returns its path.
pub fn build_rhizo() -> Result<PathBuf> {
    crate::cargo(&["build", "-p", "rhizo-cli", "--bin", "rhizo"])?;
    Ok(target_dir().join("debug").join("rhizo"))
}

/// Whether the control frames must take vsock: on a CI runner (`CI` set),
/// on a VMM that has a socket device there (Firecracker, Cloud Hypervisor,
/// and QEMU with KVM, whose runners get `/dev/vhost-vsock`), so that a
/// fallback to the serial line never hides the vsock path (change
/// `authenticate-control-channel`).
fn vsock_required(vmm: Vmm, accel: Accel) -> bool {
    std::env::var_os("CI").is_some() && (vmm.requires_kvm() || accel.uses_kvm())
}

/// The key of the broker's link (spec `control-plane`, "The broker's key"):
/// in a file of mode 0600, and in no other file of the state directory, no
/// command line and no environment of a process that can be read.
fn broker_key(must: &dyn Fn(bool, &str, &str) -> Result, state: &Path) -> Result {
    use std::os::unix::fs::PermissionsExt;
    let path = state.join("broker.key");
    let key = std::fs::read(&path).unwrap_or_default();
    let mode = std::fs::metadata(&path).map_or(0, |m| m.permissions().mode() & 0o777);
    must(
        key.len() == 65 && mode == 0o600,
        "`rhizo up --accelerator` makes the broker's key, its user's alone",
        "a `broker.key` of 65 bytes and mode 0600",
    )?;
    let files = |dir: &Path| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|e| e.path()).collect()
    };
    let processes = files(Path::new("/proc"))
        .into_iter()
        .flat_map(|p| [p.join("cmdline"), p.join("environ")]);
    let shown = files(state)
        .into_iter()
        .filter(|p| *p != path && p.is_file())
        .chain(processes)
        .find(|p| std::fs::read(p).is_ok_and(|b| b.windows(64).any(|w| *w == key[..64])));
    must(
        shown.is_none(),
        "the broker's key is in its file only",
        &format!("no copy of it, found one in {shown:?}"),
    )
}

/// Accelerators through `rhizo` (spec `control-plane`, "Listing devices",
/// and spec `accelerators`, "A granted model session"; task 1.5 of
/// `add-accelerators`), on the fake engine `rhizo up --accelerator fake`
/// registered: a cell started with a handle of 1 GiB shows in `rhizo accel
/// ls` under its domain, its grant is audited and listed, and revoked it
/// leaves; `rhizo grant accel` gives it one again, and refused one beyond
/// the device's budget, audits the refusal; a cell with a handle of 1 KiB and one session chats with the
/// fake model and is refused beyond both. Only Firecracker and Cloud
/// Hypervisor without a tap device have no broker to register.
fn accelerators(
    ok: &dyn Fn(&[&str]) -> Result<String>,
    must: &dyn Fn(bool, &str, &str) -> Result,
    vmm: Vmm,
) -> Result {
    let out = ok(&["accel", "ls"])?;
    if !out.contains("`fake`") && matches!(vmm, Vmm::Firecracker | Vmm::CloudHypervisor) {
        eprintln!(
            "(no accelerator broker on {}: accelerators not checked)",
            vmm.id()
        );
        return Ok(());
    }
    must(
        out.contains("accelerator 1 `fake`: 1 model, 1 GiB device memory"),
        "`rhizo up --accelerator fake` registers the fake engine",
        "`accelerator 1 `fake`: 1 model, 1 GiB device memory` in `rhizo accel ls`",
    )?;
    let started = |out: String| {
        out.split("cell ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .unwrap_or_default()
            .to_string()
    };
    let cell = started(ok(&[
        "run",
        "idle",
        "--detach",
        "--accel",
        "fake:infer",
        "--accel-mem",
        "1G",
    ])?);
    let out = ok(&["accel", "ls"])?;
    let row = out
        .lines()
        .find(|l| l.split_whitespace().nth(1) == Some(cell.as_str()))
        .unwrap_or_default();
    let words: Vec<&str> = row.split_whitespace().collect();
    must(
        words.get(2) == Some(&cell.as_str()) && row.contains("1 GiB"),
        "`rhizo accel ls` shows the fake device bound to the cell's domain with 1 GiB reserved",
        &format!("a row `G {cell} {cell} 1 GiB ...`"),
    )?;
    let grant = words.first().copied().unwrap_or_default().to_string();
    let out = ok(&["grants", &cell])?;
    must(
        out.contains("accelerator 1 [infer] as /run/rhizo/accel/chat"),
        "`rhizo grants` lists the accelerator handle",
        "`accelerator 1 [infer] as /run/rhizo/accel/chat`",
    )?;
    let out = ok(&["audit", "tail", "--kind", "granted"])?;
    must(
        out.contains(&format!("grant {grant}: accelerator `fake` to cell {cell}")),
        "`rhizo audit tail` shows the accelerator handle the host gave",
        &format!("a `granted` line with `grant {grant}: accelerator `fake` to cell {cell}`"),
    )?;
    ok(&["revoke", &grant])?;
    let out = ok(&["accel", "ls"])?;
    must(
        !out.lines()
            .any(|l| l.split_whitespace().nth(1) == Some(cell.as_str())),
        "a revoked accelerator handle leaves `rhizo accel ls`",
        &format!("no row of cell {cell}"),
    )?;
    let out = ok(&["audit", "tail", "--kind", "revoked"])?;
    must(
        out.contains(&format!("grant {grant} ")),
        "`rhizo audit tail` shows the revoked accelerator handle",
        &format!("a `revoked` line with `grant {grant}`"),
    )?;
    // The host grants one to the running cell (`rhizo grant accel`, task
    // 1.7), and a second one beyond the device's budget is refused and
    // audited as the tree's refusals are.
    let grant_accel = |label: &str| {
        ok(&[
            "grant",
            "accel",
            "1",
            "--to",
            &cell,
            "--rights",
            "infer",
            "--label",
            label,
            "--accel-mem",
            "1G",
        ])
    };
    let out = grant_accel("gpu")?;
    let entry = format!("to cell {cell}: accelerator 1 [infer] as /run/rhizo/accel/gpu");
    must(
        out.contains(&entry),
        "`rhizo grant accel` reports the grant",
        &format!("`granted G {entry}`"),
    )?;
    let out = ok(&["accel", "ls"])?;
    must(
        out.lines()
            .any(|l| l.split_whitespace().nth(1) == Some(cell.as_str()) && l.contains("1 GiB")),
        "`rhizo accel ls` shows the handle `rhizo grant accel` gave",
        &format!("a row `G {cell} {cell} 1 GiB ...`"),
    )?;
    must(
        grant_accel("more").is_err(),
        "`rhizo grant accel` beyond what the device has left is refused",
        "a failure",
    )?;
    // The kernel sends the record unasked, right after the reply: it may
    // reach the host's log after `audit tail` reads it.
    let why = format!("grant to cell {cell}: beyond what accelerator `fake` has left to give");
    let deadline = Instant::now() + Duration::from_secs(10);
    let out = loop {
        let out = ok(&["audit", "tail", "--kind", "tree-denied"])?;
        if out.contains(&why) || Instant::now() > deadline {
            break out;
        }
        thread::sleep(Duration::from_millis(100));
    };
    must(
        out.contains(&why),
        "`rhizo audit tail` shows the refused accelerator grant",
        &format!("a `tree-denied` line with `{why}`"),
    )?;
    ok(&["kill", &cell])?;
    let out = ok(&[
        "run",
        "accel",
        "--accel",
        "fake:infer",
        "--accel-mem",
        "1K",
        "--accel-sessions",
        "1",
        "--",
        "chat",
        "chat",
    ])?;
    let lines: Vec<&str> = out.lines().filter(|l| !l.starts_with("[rhizo]")).collect();
    must(
        lines.len() == 5
            && lines[0].starts_with("tokens ")
            && lines[0].split(' ').count() == 9
            && lines[2] == "big 122"
            && lines[3] == "second 122"
            && lines[4].starts_with("after "),
        "a cell started with `--accel fake:infer` chats with the fake model, within its budget",
        "`tokens` (8), `more`, `big 122`, `second 122`, `after`",
    )
}

/// What [`sessions_across_restart`] uses of [`check`].
struct Restart<'a> {
    ok: &'a dyn Fn(&[&str]) -> Result<String>,
    must: &'a dyn Fn(bool, &str, &str) -> Result,
    refused: &'a dyn Fn(&[&str]) -> Result,
    started: &'a dyn Fn(String) -> String,
    /// `rhizo up` again, once the VM is down.
    up: &'a dyn Fn() -> Result<String>,
    /// `rhizo attach` to a cell, read up to a line that starts with the
    /// second argument.
    attach_until: &'a dyn Fn(&str, &str) -> Result<String>,
    files: &'a Path,
}

/// A raw client of `rhizo up`'s socket asks for cell `cell`'s output
/// under identifier `id`: the kernel's `Done`, or its refusal.
fn watch_on(stream: &mut UnixStream, id: u32, cell: &str) -> Result<Message> {
    let cell = cell.parse().map_err(|_| format!("no cell `{cell}`"))?;
    stream
        .write_all(&Request::Output(cell).encode(id))
        .map_err(|e| e.to_string())?;
    read_reply(stream, id)
}

/// Reads output frames from `stream` until one holds `text`.
fn output_with(stream: &mut UnixStream, text: &str) -> Result {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let (mut decoder, mut seen) = (Decoder::any_version(), Vec::new());
    let mut buf = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut buf)
            .map_err(|e| format!("no `{text}`: {e}"))?;
        if n == 0 {
            return Err(format!("no `{text}`: the socket closed"));
        }
        for &byte in &buf[..n] {
            if let Some(Item::Frame(f)) = decoder.push(byte)
                && let Ok(Message::Output { data, .. }) = Message::decode(&f)
            {
                seen.extend(data);
                if String::from_utf8_lossy(&seen).contains(text) {
                    return Ok(());
                }
            }
        }
    }
}

/// Watches that end with their client (change `end-watches`, spec
/// `control-plane`), on `ballast await` with 1 MiB:
/// - output printed while nobody watches, after two watches closed, is
///   shown once by the next `attach`, then the end;
/// - output a live watcher saw is not shown by a later `attach`;
/// - a scoped client's 9th `output` on a cell is refused, the operator's
///   still accepted up to its 16th and refused at its 17th; once all
///   closed, the operator's is accepted again, as their unwatches took
///   them out of the kernel's list.
fn watches_end(r: &Restart, socket: &Path, scope: &dyn Fn(&str) -> Result<Scope>) -> Result {
    let (ok, must) = (r.ok, r.must);
    let connect = || UnixStream::connect(socket).map_err(|e| e.to_string());
    let accepted = |m: Result<Message>| matches!(m, Ok(Message::Done { .. }));
    let refused = |m: Result<Message>| {
        matches!(
            m,
            Ok(Message::Failed {
                error: rhizo_control::Error::Invalid,
                ..
            })
        )
    };
    let idle = (r.started)(ok(&["run", "idle", "--detach"])?);
    let grant = |cell: &str, label: &str| {
        ok(&[
            "grant", "cell", &idle, "--to", cell, "--rights", "observe", "--label", label,
        ])
    };
    let ballast = || -> Result<String> {
        let cell = (r.started)(ok(&["run", "ballast", "--detach", "--", "await", "1"])?);
        (r.attach_until)(&cell, "filled")?;
        Ok(cell)
    };
    // Two closed watches, then the cell prints and ends.
    let cell = ballast()?;
    for id in [1, 2] {
        must(
            accepted(watch_on(&mut connect()?, id, &cell)),
            "an `output` on a running cell is accepted",
            "`Done`",
        )?;
    }
    grant(&cell, "go")?;
    grant(&cell, "check")?;
    let shown = (r.attach_until)(&cell, "[rhizo] cell")?;
    must(
        shown.matches("wrote").count() == 1
            && shown.matches("checked").count() == 1
            && shown.ends_with(&format!("[rhizo] cell {cell} exited 0\n")),
        "output while nobody watched, after two closed watches, is shown once, then the end",
        "`wrote` and `checked` once each, then `[rhizo] cell N exited 0`",
    )?;
    // A live watcher saw it: a later `attach` does not show it.
    let cell = ballast()?;
    let mut live = connect()?;
    must(
        accepted(watch_on(&mut live, 1, &cell)),
        "a live watch",
        "`Done`",
    )?;
    must(
        accepted(watch_on(&mut connect()?, 1, &cell)),
        "a watch that closes",
        "`Done`",
    )?;
    grant(&cell, "go")?;
    output_with(&mut live, "wrote")?;
    drop(live);
    grant(&cell, "check")?;
    let shown = (r.attach_until)(&cell, "[rhizo] cell")?;
    must(
        !shown.contains("wrote") && shown.contains("checked"),
        "output a live watcher saw is not shown to a later `attach`",
        "`checked` and no `wrote`",
    )?;
    // Bounds: 8 for a scoped client, 16 in all.
    let cell = ballast()?;
    let scoped = scope(&cell)?;
    let mut held = Vec::new();
    for n in 1..=9 {
        let mut stream = scoped.connect()?;
        let reply = watch_on(&mut stream, n, &cell);
        must(
            if n <= 8 {
                accepted(reply)
            } else {
                refused(reply)
            },
            "a scoped client's 9th watch of a cell is refused",
            "8 accepted, the 9th `Invalid`",
        )?;
        held.push(stream);
    }
    for n in 9..=17 {
        let mut stream = connect()?;
        let reply = watch_on(&mut stream, n, &cell);
        must(
            if n <= 16 {
                accepted(reply)
            } else {
                refused(reply)
            },
            "the operator's watches go on to 16, and the 17th is refused",
            "8 more accepted, the 17th `Invalid`",
        )?;
        held.push(stream);
    }
    drop(held);
    drop(scoped);
    // The unwatches race the next request: wait for them.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut again = connect()?;
    let mut n = 100;
    while !accepted(watch_on(&mut again, n, &cell)) {
        must(
            Instant::now() < deadline,
            "closed watches leave the kernel's list",
            "an `output` accepted again once the 16 closed",
        )?;
        thread::sleep(Duration::from_millis(50));
        n += 1;
    }
    drop(again);
    ok(&["kill", &cell])?;
    ok(&["kill", &idle])?;
    Ok(())
}

/// Tracked and diff saves (spec `control-plane`, "Diff save" and "Diff
/// load", task 3.1 of `diff-save`): `ballast await` with 8 MiB is saved
/// with `--track`, resumed, made to write one page (granted `go`),
/// suspended and saved with `--since`, then again with `--since` that
/// diff (a chain). The first diff is under half the whole file; a base
/// that is not the last tracked save, or no tracked save, is refused; a
/// diff whose base is not in reach is refused. The cell killed, the last
/// diff loads, rebuilt on the host, and the loaded cell, granted `check`
/// once resumed, reads its memory back as the killed one had it.
fn diff_saves(r: &Restart) -> Result {
    let (ok, must, refused) = (r.ok, r.must, r.refused);
    let path = |name: &str| r.files.join(name).to_string_lossy().into_owned();
    let size = |name: &str| std::fs::metadata(r.files.join(name)).map_or(0, |m| m.len());
    let idle = (r.started)(ok(&["run", "idle", "--detach"])?);
    let cell = (r.started)(ok(&["run", "ballast", "--detach", "--", "await"])?);
    (r.attach_until)(&cell, "filled")?;
    ok(&["suspend", &cell])?;
    ok(&["save", &cell, &path("plain.rhz")])?;
    refused(&[
        "save",
        &cell,
        &path("never.rhz"),
        "--since",
        &path("plain.rhz"),
    ])?;
    ok(&["save", &cell, &path("first.rhz"), "--track"])?;
    ok(&["resume", &cell])?;
    ok(&[
        "grant",
        "cell",
        &idle,
        "--to",
        &cell,
        "--rights",
        "observe,message",
        "--label",
        "go",
    ])?;
    (r.attach_until)(&cell, "wrote")?;
    ok(&["suspend", &cell])?;
    let out = ok(&[
        "save",
        &cell,
        &path("diff.rhz"),
        "--since",
        &path("first.rhz"),
    ])?;
    must(
        out.contains(&format!("a diff of {}", path("first.rhz")))
            && 2 * size("diff.rhz") < size("first.rhz"),
        "`rhizo save --since` writes a diff of the tracked save, under half of it",
        "`saved N to FILE (... MiB, a diff of BASE)`, under half of BASE's size",
    )?;
    refused(&[
        "save",
        &cell,
        &path("never.rhz"),
        "--since",
        &path("first.rhz"),
    ])?;
    ok(&[
        "save",
        &cell,
        &path("diff2.rhz"),
        "--since",
        &path("diff.rhz"),
    ])?;
    ok(&["kill", &cell])?;
    let alone = r.files.join("alone");
    std::fs::create_dir_all(&alone)
        .and_then(|()| std::fs::copy(r.files.join("diff2.rhz"), alone.join("diff2.rhz")))
        .map_err(|e| format!("cannot copy diff2.rhz: {e}"))?;
    refused(&["load", &alone.join("diff2.rhz").to_string_lossy()])?;
    refused(&[
        "load",
        &alone.join("diff2.rhz").to_string_lossy(),
        "--base",
        &alone.to_string_lossy(),
    ])?;
    let out = ok(&[
        "load",
        &alone.join("diff2.rhz").to_string_lossy(),
        "--base",
        &r.files.to_string_lossy(),
        "--bind",
        &format!("go={idle}"),
    ])?;
    let loaded = out
        .split_once(" as suspended cell ")
        .and_then(|(_, rest)| rest.split(' ').next())
        .map(String::from)
        .ok_or_else(|| String::from("`rhizo load` names no cell"))?;
    // Without rights stated, `observe`, whatever else the file asks for
    // (change `bind-states-the-rights`).
    let line = format!("go on cell {idle}: observe (the file asked for observe,message)\n");
    must(
        out.contains(&line),
        "`rhizo load --bind` without rights gives `observe`",
        &line,
    )?;
    // Spec `control-plane`, "A file saved and loaded" (change
    // `record-saved-files`): the same digest in both records.
    let out = ok(&["audit", "tail"])?;
    let recorded = |kind: &str, file: &Path| -> Option<(String, String)> {
        let file = format!("\"file\":{:?}", file.to_string_lossy());
        let line = (out.lines().rev()).find(|l| l.contains(kind) && l.contains(&file))?;
        let digest = line.split_once("\"digest\":\"")?.1.get(..128)?;
        Some((digest.into(), line.into()))
    };
    let saved = recorded("host saved", &r.files.join("diff2.rhz"));
    let back = recorded("host loaded", &alone.join("diff2.rhz"));
    // The CRC-32C of what crossed: the kernel names the one the rebuilt
    // diff ends in, `rhizo` both that and the one the kernel's diff ended
    // in (design D3 and D4 of `record-saves-in-the-kernel`).
    let crc = |of: &Option<(String, String)>| -> Option<String> {
        let (_, crc) = of.as_ref()?.1.split_once("\"crc\":\"")?;
        crc.get(..8).map(String::from)
    };
    let (sent, taken) = (crc(&saved), crc(&back));
    let whole = std::fs::read(r.files.join("diff2.rhz")).unwrap_or_default();
    let ends = (whole.last_chunk()).map(|&c| format!("{:08x}", u32::from_le_bytes(c)));
    must(
        taken.as_ref().is_some_and(|crc| {
            let named = format!("crc {crc}: load a cell, ");
            out.lines()
                .any(|l| l.contains(" created ") && l.contains(&named))
        }) && sent.is_some()
            && sent != ends
            && taken != ends,
        "the kernel's record of a load and `rhizo`'s name one CRC-32C",
        "a `created` line with the `crc` of the `host loaded` one, and neither \
         that nor the `host saved` one's the CRC-32C the diff's file ends in",
    )?;
    // The diff crossed once: the kernel's own record of it, too (D3).
    must(
        sent.as_ref().is_some_and(|crc| {
            let named = format!("save --track --since of cell {cell}, ");
            let of = |l: &&str| l.contains(&named) && l.contains(&format!(" crc {crc}, to "));
            out.lines().filter(of).count() == 1
        }),
        "the kernel's record of a save and `rhizo`'s name one CRC-32C",
        "one `saved` line of the kernel with the `crc` of the `host saved` one",
    )?;
    must(
        saved.zip(back).is_some_and(|((s, from), (l, to))| {
            s == l
                && from.contains(&format!("\"cell\":{cell},"))
                && to.contains(&format!("\"cells\":[{loaded}]"))
        }),
        "`rhizo audit tail` shows the file saved and loaded, with one digest",
        "a `host saved` and a `host loaded` line naming the cells, the files and the same digest",
    )?;
    ok(&["resume", &loaded])?;
    let grants = ok(&["grants"])?;
    must(
        grants.lines().any(|l| {
            l.split_whitespace().nth(1) == Some(loaded.as_str())
                && l.contains(&format!("cell {idle} [observe] as "))
        }),
        "a handle bound without rights holds `observe` alone",
        &format!("cell {loaded} holding `cell {idle} [observe]`"),
    )?;
    ok(&[
        "grant", "cell", &idle, "--to", &loaded, "--rights", "observe", "--label", "check",
    ])?;
    (r.attach_until)(&loaded, "checked")?;
    ok(&["kill", &idle])?;
    Ok(())
}

/// Model sessions across `rhizo down` and `rhizo up` (spec
/// `accelerators`, "Saved and loaded across a restart", task 2.5 of
/// `add-accelerators`): a cell whose session on the fake took a context
/// is saved, the VM restarted, and its file loaded with `--bind-accel`;
/// resumed, it goes on as a cell never saved does (the same tokens), its
/// binding audited; the console says at the power off that nothing was
/// prefilled again. Labels its snapshot does not record, and accelerators
/// not registered, are refused; a handle beyond what the accelerator has
/// left leaves the cell suspended again.
fn sessions_across_restart(r: &Restart) -> Result {
    let (ok, must) = (r.ok, r.must);
    let line = |out: &str| {
        out.lines()
            .find(|l| l.starts_with("tokens "))
            .unwrap_or_default()
            .to_string()
    };
    let expected = line(&ok(&[
        "run",
        "accel",
        "--accel",
        "fake:infer",
        "--",
        "fork",
        "chat",
    ])?);
    let handle = ["--accel", "fake:infer", "--accel-kv", "64M"];
    let mut words = vec!["run", "accel", "--detach"];
    words.extend(handle);
    words.extend(["--", "await", "chat"]);
    let saved = (r.started)(ok(&words)?);
    (r.attach_until)(&saved, "ready")?;
    ok(&["suspend", &saved])?;
    let file = r.files.join("sessions.rhz").to_string_lossy().into_owned();
    ok(&["save", &saved, &file])?;
    ok(&["down"])?;
    (r.up)()?;
    (r.refused)(&["load", &file, "--bind-accel", "nothing=fake"])?;
    (r.refused)(&["load", &file, "--bind-accel", "chat=none"])?;
    let out = ok(&[
        "load",
        &file,
        "--bind-accel",
        "chat=fake",
        "--accel-kv",
        "64M",
    ])?;
    let loaded = out
        .split_once(" as suspended cell ")
        .and_then(|(_, rest)| rest.split(' ').next())
        .map(String::from)
        .unwrap_or_default();
    ok(&["resume", &loaded])?;
    let idle = (r.started)(ok(&["run", "idle", "--detach"])?);
    ok(&[
        "grant", "cell", &idle, "--to", &loaded, "--rights", "observe", "--label", "go",
    ])?;
    let out = ok(&["attach", &loaded])?;
    must(
        !expected.is_empty() && line(&out) == expected && out.contains(" exited 0"),
        "a model session loaded with `--bind-accel` goes on as one never saved",
        &format!("`{expected}` and `exited 0`"),
    )?;
    let out = ok(&["audit", "tail", "--kind", "granted"])?;
    must(
        out.contains(&format!("accelerator `fake` to cell {loaded}"))
            && out.contains("label `chat` (bound at load)"),
        "`rhizo audit tail` shows the accelerator handle bound at the load",
        "a `granted` line with `label `chat` (bound at load)`",
    )?;
    // A handle the accelerator refuses at the resume: the cell is
    // suspended again, holding none.
    let out = ok(&[
        "load",
        &file,
        "--bind-accel",
        "chat=fake",
        "--accel-mem",
        "2G",
    ])?;
    let late = out
        .split_once(" as suspended cell ")
        .and_then(|(_, rest)| rest.split(' ').next())
        .map(String::from)
        .unwrap_or_default();
    (r.refused)(&["resume", &late])?;
    let out = ok(&["ps"])?;
    must(
        out.lines()
            .any(|l| l.split_whitespace().next() == Some(late.as_str()) && l.contains("suspended")),
        "a loaded cell whose accelerator binding is refused at its resume is suspended again",
        &format!("a line `{late} suspended ...`"),
    )?;
    for c in [&idle, &loaded, &late] {
        ok(&["kill", c])?;
    }
    let _ = std::fs::remove_file(&file);
    Ok(())
}

/// What the module part of [`check`] uses of it.
struct ModulesPart<'a> {
    ok: &'a dyn Fn(&[&str]) -> Result<String>,
    must: &'a dyn Fn(bool, &str, &str) -> Result,
    refused_with: &'a dyn Fn(&[&str], &str) -> Result,
    started: &'a dyn Fn(String) -> String,
    /// The run's files, the trust directory among them.
    files: &'a Path,
    /// `rhizo` and the VM's state, to follow a cell's output.
    rhizo: &'a Path,
    state: &'a Path,
}

/// A module file (task 2.1 of `add-cell-modules`): `snapshot`, then the
/// canonical manifest of module `name` at version 1 for this
/// architecture, asking for `egress` and running in at least `min`, then
/// the manifest's length.
fn module_file(snapshot: &[u8], name: &str, egress: &str, min: &str) -> Vec<u8> {
    let manifest = format!(
        "arch = \"{}\"\negress_request = \"{egress}\"\nname = \"{name}\"\nversion = \"1\"\n\n\
         [min_limits]\nmemory = \"{min}\"\nsockets = 2\n",
        arch::current().id()
    );
    let mut file = snapshot.to_vec();
    file.extend_from_slice(manifest.as_bytes());
    file.extend_from_slice(&(manifest.len() as u32).to_le_bytes());
    file
}

/// Modules through `rhizo` (task 2.2 of `add-cell-modules`, protocol 6):
/// two modules made of a frozen `idle` and loaded unsigned, `module list`
/// and `module check` on them; a root agent started with a policy (`run
/// --modules`) whose add waits for the operator, which `rhizo approvals`
/// lists, `rhizo approve` makes and `rhizo deny` refuses the second,
/// both in the audit log (moved from task 1.3); an agent delegating a
/// policy to its module, which `rhizo ps --tree` shows on the module
/// (moved from 1.3a); `module unload --kill` ending the module's child;
/// and an agent's lockfile, which `module request` takes and shows (task
/// 3.2b).
fn modules_part(p: &ModulesPart) -> Result {
    let ModulesPart {
        ok,
        must,
        refused_with,
        started,
        files,
        rhizo,
        state,
    } = *p;
    let wait = |what: &str, expected: &str, words: &[&str], seen: &dyn Fn(&str) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let out = ok(words)?;
            if seen(&out) {
                return Ok(out);
            }
            if Instant::now() > deadline {
                return must(false, what, expected).map(|()| out);
            }
            thread::sleep(Duration::from_millis(100));
        }
    };
    let at = |name: &str| files.join(name).to_string_lossy().into_owned();
    let write = |name: &str, bytes: &[u8]| {
        std::fs::write(files.join(name), bytes).map_err(|e| format!("cannot write {name}: {e}"))
    };
    let source = started(ok(&["run", "idle", "--detach"])?);
    ok(&["freeze", &source])?;
    ok(&["save", &source, &at("idle.rhz")])?;
    ok(&["kill", &source])?;
    let snapshot =
        std::fs::read(files.join("idle.rhz")).map_err(|e| format!("cannot read idle.rhz: {e}"))?;
    write("net.rzmod", &module_file(&snapshot, "net", "full", "4M"))?;
    write(
        "coder.rzmod",
        &module_file(&snapshot, "coder", "none", "4M"),
    )?;
    std::fs::create_dir_all(files.join("trust/keys"))
        .map_err(|e| format!("cannot make the trust directory: {e}"))?;
    refused_with(&["module", "load", &at("net.rzmod")], "net.rzmod.minisig")?;
    for name in ["net.rzmod", "coder.rzmod"] {
        let out = ok(&["module", "load", &at(name), "--unsigned"])?;
        must(
            out.contains("loaded module") && out.contains("unsigned"),
            "`rhizo module load --unsigned` loads the module",
            "`loaded module ... unsigned as template N`",
        )?;
    }
    refused_with(
        &["module", "load", &at("net.rzmod"), "--unsigned"],
        "loaded already",
    )?;
    let out = ok(&["module", "list"])?;
    must(
        out.lines()
            .any(|l| l.starts_with("net 1 ") && l.contains("(memory from its file)  unsigned"))
            && out.lines().any(|l| l.starts_with("coder 1 "))
            && out.contains("2 loaded"),
        "`rhizo module list` shows both modules, unsigned",
        "`net 1 ... (memory from its file)  unsigned`, `coder 1 ...` and `2 loaded`",
    )?;
    let out = ok(&["module", "check"])?;
    must(
        out.contains("2 loaded and 0 catalogue modules checked, 0 findings"),
        "`rhizo module check` finds nothing revoked in an empty trust directory",
        "`2 loaded and 0 catalogue modules checked, 0 findings`",
    )?;
    // A root agent whose adds of `net`, which asks for egress, wait for
    // the operator.
    write(
        "root.toml",
        b"[budget]\nchildren = 2\nmemory = \"8M\"\nsockets = 4\n\n\
          [[allow]]\nmodule = \"net\"\negress = \"granted\"\nunsigned = true\n",
    )?;
    let root = started(ok(&[
        "run",
        "asker",
        "--detach",
        "--modules",
        &at("root.toml"),
        "--egress",
        "full",
        "--mem",
        "64M",
        "--sockets",
        "64",
        "--cells",
        "4",
        "--",
        "root",
    ])?);
    // The number of the root agent's waiting add, and its code.
    let asked = |out: &str| -> Option<(String, String)> {
        let mut lines = out.lines();
        let n = lines.find_map(|l| {
            l.strip_prefix("add ")?
                .strip_suffix(&format!(", of cell {root}"))
        })?;
        let code = lines.next()?.trim().strip_prefix("code:")?.trim();
        Some((n.into(), code.into()))
    };
    let out = wait(
        "`rhizo approvals` lists the root agent's add of `net`",
        "`add N, of cell CELL`, its code and `1 waiting`",
        &["approvals"],
        &|out| asked(out).is_some() && out.contains("1 waiting"),
    )?;
    // All it grants (change `show-whole-approvals`).
    let shows = |name: &str, text: &str| {
        let row = format!("  {:13}{text}", format!("{name}:"));
        must(
            out.lines().any(|l| l.starts_with(&row)),
            "the approval shows what it grants",
            &format!("`{}`", row.trim()),
        )
    };
    for (name, text) in [
        ("module", "net"),
        ("version", "1"),
        ("label", "n"),
        ("egress", "full"),
        ("signature", "NONE"),
        ("memory", "4 MiB"),
        ("may add", "no modules"),
    ] {
        shows(name, text)?;
    }
    let (first, code) = asked(&out).unwrap_or_default();
    // Not at a terminal: by the code of what was shown only.
    refused_with(&["approve", &first], "needs the code")?;
    let other: String = code.chars().rev().collect();
    refused_with(&["approve", &first, &other], "not the code of what waits")?;
    let still = ok(&["approvals"])?;
    must(
        asked(&still) == Some((first.clone(), code.clone())),
        "an approval refused leaves the add waiting",
        "the same number and code in `rhizo approvals`",
    )?;
    let out = ok(&["approve", &first, &code])?;
    must(
        out.contains(&format!("approved {first} (code {code})")),
        "`rhizo approve` prints the code it approved",
        "`approved N (code CODE)`",
    )?;
    // Its child, then the second add waiting.
    // The module child's row: indented, its module as its image.
    let row_of = |out: &str| {
        out.lines()
            .any(|l| l.starts_with("  ") && l.contains(" net ") && !l.contains("modules"))
    };
    let out = wait(
        "`rhizo approve` makes the module child, and the second add waits",
        "a child under the agent in `ps --tree`, then another approval",
        &["approvals"],
        &|out| asked(out).is_some_and(|(n, _)| n != first),
    )?;
    let (second, _) = asked(&out).unwrap_or_default();
    refused_with(&["approve", &second, &code], "not the code of what waits")?;
    let tree = ok(&["ps", "--tree"])?;
    must(
        row_of(&tree),
        "the approved module child is under the agent",
        "an indented row for `n`",
    )?;
    ok(&["deny", &second])?;
    wait(
        "`rhizo deny` refuses the second add",
        "`0 waiting`",
        &["approvals"],
        &|out| out.contains("0 waiting"),
    )?;
    wait(
        "the audit log records the operator's answers",
        "`approved` and `approval-refused` lines for the agent",
        &["audit", "tail"],
        &|out| {
            out.lines()
                .any(|l| l.contains("approved") && l.contains("by the operator"))
                && out.lines().any(|l| l.contains("approval-refused"))
        },
    )?;
    // An agent delegating a policy to its module `coder`.
    write(
        "delegator.toml",
        b"[budget]\nchildren = 4\nmemory = \"32M\"\nsockets = 16\n\n\
          [[allow]]\nmodule = \"coder\"\nunsigned = true\n\
          [[allow]]\nmodule = \"python\"\nversion = \"3\"\n\
          [[allow]]\nmodule = \"numpy\"\n[[allow]]\nmodule = \"net\"\n",
    )?;
    let delegator = started(ok(&[
        "run",
        "asker",
        "--detach",
        "--modules",
        &at("delegator.toml"),
        "--mem",
        "64M",
        "--sockets",
        "64",
        "--cells",
        "8",
        "--",
        "delegator",
    ])?);
    let shown =
        "delegated modules python 3, numpy, net; 2 children, mem 8M, 4 sockets, approver host";
    let out = wait(
        "`rhizo ps --tree` shows the policy the agent delegated to its module",
        shown,
        &["ps", "--tree"],
        &|out| out.contains(shown),
    )?;
    must(
        out.contains("modules coder (unsigned), python 3, numpy, net; 4 children, mem 32M"),
        "`rhizo ps --tree` shows the agent's own policy",
        "`modules coder (unsigned), python 3, numpy, net; 4 children, mem 32M`",
    )?;
    // Unloaded with `--kill`: the approved child ends, and the table
    // holds `coder` alone.
    let out = ok(&["module", "unload", "net", "--kill"])?;
    let child = out.split(['[', ']']).nth(1).unwrap_or_default().to_string();
    must(
        out.contains("unloaded module net 1") && child.parse::<u32>().is_ok(),
        "`rhizo module unload --kill` drops the module and ends its child",
        "`unloaded module net 1` and `ended its children [N]`",
    )?;
    let out = ok(&["ps"])?;
    must(
        out.lines()
            .any(|l| l.split_whitespace().next() == Some(child.as_str()) && l.contains("killed")),
        "the module's child is ended",
        &format!("a `killed` line for cell {child}"),
    )?;
    let out = ok(&["module", "list"])?;
    must(
        !out.contains("net 1 ") && out.contains("1 loaded"),
        "`rhizo module list` no longer shows `net`",
        "`coder` alone, `1 loaded`",
    )?;
    refused_with(&["module", "unload", "net"], "no module net is loaded")?;
    for cell in [&root, &delegator] {
        ok(&["kill", cell, "--tree"])?;
    }
    ok(&["module", "unload", "coder"])?;
    // An agent asks the operator for a module with a lockfile (task
    // 3.2b): `module request` takes and shows it, after which the agent
    // asks again, and the second shows beside the first, kept on the host.
    let asker = started(ok(&[
        "run",
        "asker",
        "--detach",
        "--modules",
        &at("root.toml"),
        "--mem",
        "64M",
        "--sockets",
        "64",
        "--cells",
        "4",
        "--",
        "lockfile",
    ])?);
    // Its refusals and its first request answered before the host takes
    // anything.
    let attached = std::cell::RefCell::new(String::new());
    let mut follow = Chat::start(rhizo, state, &["attach", &asker], &attached)?;
    let first = follow.until("done");
    must(
        first.as_ref().is_ok_and(|out| {
            out.contains("big 90\nempty 22\nrequest 0 ") && out.ends_with("\nagain 16\ndone\n")
        }),
        "the kernel keeps one lockfile per cell, at most 16 KiB and not empty",
        "`big 90`, `empty 22`, `request 0 N`, `again 16`, then `done`",
    )?;
    let shown = |out: &str, n: usize| {
        out.matches(&format!(" from cell {asker} (39 bytes, "))
            .count()
            == n
            && out.contains("\n  rhizo-demo==1.0 \\\n      --hash=sha256:00\n")
    };
    let out = ok(&["module", "request"])?;
    must(
        shown(&out, 1) && out.ends_with("1 new, 1 waiting\n"),
        "`rhizo module request` takes the agent's lockfile from the kernel and shows it",
        &format!(
            "`request N from cell {asker} (39 bytes, ...)`, the lockfile and `1 new, 1 waiting`"
        ),
    )?;
    let again = follow.until("after 0 ");
    must(
        again.is_ok(),
        "the agent asks again once its lockfile was taken",
        "`after 0 M`",
    )?;
    wait(
        "the second request shows beside the first, kept on the host",
        "two requests from the agent, `2 waiting`",
        &["module", "request"],
        &|out| shown(out, 2) && out.ends_with("2 waiting\n"),
    )?;
    ok(&["kill", &asker])?;
    let _ = follow.finish();
    wait(
        "the audit log records the module requests",
        "`module-requested` lines for the agent",
        &["audit", "tail", "--kind", "module-requested"],
        &|out| out.matches("a lockfile of 39 bytes").count() == 2,
    )?;
    wait(
        "the audit log records the modules loaded and unloaded",
        "`module-loaded` and `module-unloaded` lines",
        &["audit", "tail"],
        &|out| out.contains("module-loaded") && out.contains("module-unloaded"),
    )?;
    Ok(())
}

/// The `control` test step (spec `control-plane`): boots `kernel` with
/// `rhizo up` on `vmm` and drives it with `rhizo` as a user would: a
/// program run to its end, an idle cell suspended, resumed, forked, killed
/// and listed, a small cell tree placed, moved, narrowed, suspended,
/// resumed, reached through a scoped socket and killed as one, and the
/// CPython agent against the host's fake model, its transcript checked.
/// First, connections to its vsock without the secret are refused.
pub fn check(vmm: Vmm, accel: Accel, kernel: &Path, rhizo: &Path, reproduce: &str) -> Result {
    strangers_are_refused(vmm, accel, kernel, reproduce)?;
    output_stays_in_its_frames(vmm, accel, kernel, reproduce)?;
    let fail = |why: String| {
        Failure::new("control", "the kernel records each save before it sends it")
            .expected("one `saved` record a save, or none of its bytes sent")
            .actual(why)
            .hint("`Server::send` in `kernel/src/control.rs`")
            .reproduce(reproduce)
            .into_error()
    };
    saves_are_recorded(vmm, accel, kernel).map_err(fail)?;
    no_save_goes_unrecorded(vmm, accel, kernel).map_err(fail)?;
    parts::transfers_go_in_parts(vmm, accel, kernel).map_err(|why| {
        Failure::new(
            "control",
            "saves and loads go in parts, with cells running between them",
        )
        .expected("the operator answered during each, loads refused once their parent ends")
        .actual(why)
        .hint("`Server::part` in `kernel/src/control.rs`")
        .reproduce(reproduce)
        .into_error()
    })?;
    ports::share_the_way(vmm, accel, kernel).map_err(|why| {
        Failure::new("control", "connections to cells' ports share the channel")
            .expected("every byte in its place, a third of a loud cell's for another, and replies")
            .actual(why)
            .hint("`Server::flush` in `kernel/src/control.rs` and `kernel/src/cell/inbound.rs`")
            .reproduce(reproduce)
            .into_error()
    })?;
    let volumes = volumes::check(vmm, accel, kernel)
        .and_then(|()| volumes::commands(vmm, accel, kernel, rhizo));
    volumes.map_err(|why| {
        Failure::new("control", "volumes, asked for in frames and with `rhizo`")
            .expected("what `add-volumes` says of each request")
            .actual(why)
            .hint("`kernel/src/control/volumes.rs`")
            .reproduce(reproduce)
            .into_error()
    })?;
    let state = target_dir()
        .join("xtask-test")
        .join(arch::current().id())
        .join(format!("control-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    std::fs::create_dir_all(&state)
        .map_err(|e| format!("cannot create {}: {e}", state.display()))?;
    let log = std::cell::RefCell::new(String::new());
    // `rhizo words`, given `input` on its standard input (passphrases).
    let rhizo_with = |words: &[&str], input: &str| -> Result<(bool, String)> {
        let cannot = |e: stdio::Error| format!("cannot run {}: {e}", rhizo.display());
        let mut child = Command::new(rhizo)
            .arg("--state")
            .arg(&state)
            .args(words)
            // A trust directory, catalogue and signing keys of this run's
            // own, beside the state, which `rhizo down` leaves with its
            // logs only.
            .env("RHIZO_TRUST", state.with_extension("files").join("trust"))
            .env(
                "RHIZO_CATALOGUE",
                state.with_extension("files").join("catalogue"),
            )
            .env("XDG_CONFIG_HOME", state.with_extension("files"))
            .current_dir(workspace_root())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(cannot)?;
        // A command that reads nothing ends without it: not an error.
        let _ = child
            .stdin
            .take()
            .expect("piped")
            .write_all(input.as_bytes());
        let out = child.wait_with_output().map_err(cannot)?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr);
        log.borrow_mut()
            .push_str(&format!("$ rhizo {}\n{stdout}{stderr}", words.join(" ")));
        Ok((out.status.success(), format!("{stdout}{stderr}")))
    };
    let rhizo_run = |words: &[&str]| rhizo_with(words, "");
    let fail = |what: &str, expected: &str| {
        let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
        Failure::new("control", what)
            .expected(expected)
            .actual({
                // What rhizo said last first: a summary of the failure shows
                // only its first line.
                let log = log.borrow();
                let last = log
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("");
                format!("{last}\nrhizo said:\n{log}\nconsole:\n{console}")
            })
            .hint("the commands and their output are above, then the kernel's console")
            .reproduce(reproduce)
            .into_error()
    };
    let ok = |words: &[&str]| -> Result<String> {
        match rhizo_run(words)? {
            (true, out) => Ok(out),
            (false, _) => Err(fail(
                &format!("`rhizo {}` failed", words.join(" ")),
                "success",
            )),
        }
    };
    let must = |cond: bool, what: &str, expected: &str| -> Result {
        if cond {
            Ok(())
        } else {
            Err(fail(what, expected))
        }
    };
    let kernel_path = kernel.to_string_lossy().into_owned();
    // Two services on the host (design D7 of `add-cell-hierarchy`): the
    // model endpoint `rhizo up --model` carves out of the deny floor, and
    // another one the floor keeps from every cell.
    let bind = match vmm {
        Vmm::QemuVirt | Vmm::QemuMicrovm | Vmm::QemuQ35 => "127.0.0.1",
        other => crate::hostnet::host_address(other),
    };
    let listen = || {
        std::net::TcpListener::bind((bind, 0))
            .and_then(|l| Ok((l.local_addr()?.port(), l)))
            .map_err(|e| format!("cannot listen on {bind}: {e}"))
    };
    let ((model_port, _model), (service_port, _service)) = (listen()?, listen()?);
    let model = format!("{bind}:{model_port}");
    // The package proxy of builder cells (design D5 of `add-cell-modules`),
    // offline, with a state of its own (`rhizo down` leaves this one's logs
    // only), serving one wheel from its cache: the build's lockfile pins it.
    let proxy_state = state.with_extension("proxy");
    let _ = std::fs::remove_dir_all(&proxy_state);
    let cache = proxy_state.join("proxy/cache/sha256");
    std::fs::create_dir_all(&cache)
        .map_err(|e| format!("cannot create {}: {e}", cache.display()))?;
    let wheel_name = "rhizo_demo-1.0-py3-none-any.whl";
    let unpinned = cache.join("unpinned");
    let demo_wheel = crate::hostnet::wheel(&[
        ("rhizo_demo/__init__.py", b"ANSWER = 42\n"),
        (
            "rhizo_demo-1.0.dist-info/METADATA",
            b"Name: rhizo-demo\nVersion: 1.0\n",
        ),
    ]);
    std::fs::write(&unpinned, &demo_wheel)
        .map_err(|e| format!("cannot write {}: {e}", unpinned.display()))?;
    let wheel_sha = crate::cpython::sha256(&unpinned)?;
    let cached = cache.join(&wheel_sha);
    std::fs::rename(&unpinned, &cached)
        .and_then(|()| std::fs::write(cached.with_extension("name"), wheel_name))
        .map_err(|e| format!("cannot seed {}: {e}", cache.display()))?;
    let lock = format!("rhizo-demo==1.0 \\\n    --hash=sha256:{wheel_sha}\n");
    let lock_path = proxy_state.join("lock.txt");
    std::fs::write(&lock_path, &lock)
        .map_err(|e| format!("cannot write {}: {e}", lock_path.display()))?;
    let listen_at = format!("{bind}:0");
    // Its lines go to the log as `proxy| `, apart from the chats'.
    let proxy_log = std::cell::RefCell::new(String::new());
    let proxy_lines = || {
        log.borrow_mut()
            .push_str(&proxy_log.take().replace("chat| ", "proxy| "));
    };
    let proxy = Chat::start(
        rhizo,
        &proxy_state,
        &[
            "proxy",
            "--lock",
            &lock_path.to_string_lossy(),
            "--listen",
            &listen_at,
            "--build",
            "control",
            "--offline",
        ],
        &proxy_log,
    )?;
    let proxy = std::cell::RefCell::new(Some(proxy));
    let started = proxy
        .borrow_mut()
        .as_mut()
        .map(|p| p.until("build control: index http://"));
    proxy_lines();
    let started = started.expect("the proxy was just started")?;
    // Ends the standalone proxy once (closing its input), checking its
    // summary.
    let end_proxy = || -> Result {
        let Some(running) = proxy.borrow_mut().take() else {
            return Ok(());
        };
        let ended = running.finish();
        proxy_lines();
        let (_, ended) = ended.map_err(|e| fail(&e, "`rhizo proxy` ends when its input closes"))?;
        must(
            ended.contains("build control ended: ") && ended.contains(" 0 denied"),
            "`rhizo proxy` ends the build when its input closes, having denied nothing",
            "`build control ended: N served, 0 denied, ...`",
        )
    };
    let (proxy_port, token) = started
        .rsplit_once(&format!("http://{bind}:"))
        .and_then(|(_, rest)| rest.trim_end().strip_suffix("/simple/"))
        .and_then(|rest| rest.split_once('/'))
        .ok_or_else(|| format!("`rhizo proxy` names no index: {started}"))?;
    let (proxy_port, token) = (proxy_port.to_string(), token.to_string());
    let index = format!("{bind}:{proxy_port}");
    let up_with = |options: &[&str]| {
        let mut args = vec!["up", "--vmm", vmm.id(), "--arch", arch::current().id()];
        args.extend(["--accel", accel.id(), "--kernel", &kernel_path]);
        args.extend(options);
        ok(&args)
    };
    let up = || {
        up_with(&[
            "--model",
            &model,
            "--accelerator",
            "fake",
            "--index",
            &index,
        ])
    };
    let started = up()?;
    let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
    must(
        !console.contains(SECRET_LINE),
        "the vsock secret stays out of the console log",
        "no secret line in `console.log`",
    )?;
    must(
        !vsock_required(vmm, accel) || console.contains("[rhizo] control frames over vsock"),
        "on a CI runner `rhizo up` carries the control frames over vsock",
        "`[rhizo] control frames over vsock` in `console.log`",
    )?;
    let mode = std::fs::metadata(&state).map_or(0, |m| {
        std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777
    });
    must(
        mode == 0o700,
        "`rhizo up` keeps its state directory to its user",
        "mode 0700",
    )?;
    // Saved snapshots live beside the state, which `down` empties.
    let files = state.with_extension("files");
    let _ = std::fs::remove_dir_all(&files);
    std::fs::create_dir_all(&files)
        .map_err(|e| format!("cannot create {}: {e}", files.display()))?;
    // Whether the scenario loaded model sessions into a VM of its own.
    let restarted = std::cell::Cell::new(false);
    let scenario = || -> Result {
        // A program the kernel holds, shown to its end.
        let out = ok(&["run", "hello"])?;
        let hello = expected::PROGRAMS
            .iter()
            .find(|p| p.0 == "hello")
            .map_or("", |p| p.1);
        must(
            out.contains(hello) && out.contains(" exited 0"),
            "`rhizo run hello` shows the cell's output and its exit",
            &format!("{hello:?} and `exited 0`"),
        )?;
        // The kernel's report of what it does not see (change
        // `contain-speculation`) is taken from its console before any cell
        // runs: `rhizo up` said it and recorded it if and only if it is
        // there, and a cell printing that very line changes nothing.
        const REPORT: &str = "rhizo: speculation: not visible to this kernel: ";
        let reported = usize::from(console.lines().any(|l| l.starts_with(REPORT)));
        let reports = |when: &str| -> Result {
            let out = ok(&["audit", "tail"])?;
            must(
                out.matches("host kernel-report").count() == reported,
                &format!("the audit log holds the kernel's own report, {when}"),
                &format!("{reported} `kernel-report` records"),
            )
        };
        must(
            started.contains("a VM each") == (reported == 1),
            "`rhizo up` repeats what the kernel does not see, with what to do",
            "a warning if and only if the kernel's console has the report",
        )?;
        reports("after `rhizo up`")?;
        let state_file = || std::fs::read(state.join("state")).unwrap_or_default();
        let before = state_file();
        let forged = format!("/spill={REPORT}a predictor barrier\n");
        let out = ok(&["run", "spill", "--file", &forged])?;
        must(
            out.contains(REPORT),
            "a cell prints the line the kernel's report has",
            "the line in the cell's output",
        )?;
        must(
            state_file() == before,
            "a cell printing the kernel's report changes no state",
            "the state file as `rhizo up` left it",
        )?;
        reports("after a cell printed one")?;
        // An idle cell through every operation.
        let out = ok(&["run", "idle", "--detach"])?;
        let cell = out
            .split("cell ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .filter(|id| id.parse::<u32>().is_ok())
            .ok_or_else(|| fail("`rhizo run --detach` names the cell", "`cell N started`"))?
            .to_string();
        let line_of = |out: &str, id: &str, state: &str| {
            out.lines()
                .any(|l| l.split_whitespace().next() == Some(id) && l.contains(state))
        };
        let out = ok(&["suspend", &cell])?;
        must(
            out.contains(&format!("suspended {cell} (")) && out.contains("round trip"),
            "`rhizo suspend` reports the snapshot and its times",
            "`suspended N (... KiB snapshot) in ... (round trip ...)`",
        )?;
        let out = ok(&["ps"])?;
        must(
            line_of(&out, &cell, "suspended"),
            "`rhizo ps` lists the suspended cell",
            "a line `N suspended (...) idle`",
        )?;
        ok(&["resume", &cell])?;
        let out = ok(&["fork", &cell, "2"])?;
        let children: Vec<String> = out
            .split(['[', ']'])
            .nth(1)
            .unwrap_or_default()
            .split(", ")
            .filter(|c| !c.is_empty())
            .map(String::from)
            .collect();
        must(
            children.len() == 2,
            "`rhizo fork N 2` makes two cells",
            "`forked N into [A, B]`",
        )?;
        // A resume takes no identifier: the children are the next two.
        let n: u32 = cell.parse().unwrap_or_default();
        must(
            children == [(n + 1).to_string(), (n + 2).to_string()],
            "a fork's cells take the next identifiers, after a suspend and resume",
            &format!("`forked {n} into [{}, {}]`", n + 1, n + 2),
        )?;
        for c in children.iter().chain([&cell]) {
            ok(&["kill", c])?;
        }
        let out = ok(&["ps"])?;
        must(
            children
                .iter()
                .chain([&cell])
                .all(|c| line_of(&out, c, "killed")),
            "`rhizo ps` lists the killed cells",
            "a `killed` line for the cell and both children",
        )?;
        ok(&["kill", &cell])?;
        let out = ok(&["ps"])?;
        must(
            !line_of(&out, &cell, ""),
            "killing an ended cell forgets it",
            "no line for it in `rhizo ps`",
        )?;
        let refused = |words: &[&str]| -> Result {
            let (succeeded, _) = rhizo_run(words)?;
            must(
                !succeeded,
                &format!("`rhizo {}` is refused", words.join(" ")),
                "a failure",
            )
        };
        refused(&["suspend", "99999"])?;
        refused(&["run", "no-such-program"])?;
        let out = ok(&["run", "idle", "--detach"])?;
        let idle = out
            .split("cell ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .unwrap_or_default()
            .to_string();
        refused(&["resume", &idle])?;
        ok(&["kill", &idle])?;
        let attach_until = |cell: &str, end: &str| {
            let attached = std::cell::RefCell::new(String::new());
            let seen = Chat::start(rhizo, &state, &["attach", cell], &attached)
                .and_then(|mut c| c.until(end));
            log.borrow_mut()
                .push_str(&attached.borrow().replace("chat| ", "attach| "));
            seen.map_err(|e| fail(&e, end))
        };
        // Signals from the host (design D9 of `add-signals`): a cell with a
        // handler takes SIGTERM and exits by itself; one without ends by
        // it, and its end names the signal; a suspended cell holds one
        // until it is resumed, and SIGKILL ends it at once; with `--tree`,
        // a suspended parent's SIGKILL leaves the rest still answered for.
        let detached = |words: &[&str]| -> Result<String> {
            let out = ok(words)?;
            let cell = out.split("cell ").nth(1).and_then(|r| r.split(' ').next());
            Ok(cell.unwrap_or_default().to_string())
        };
        let handler = detached(&["run", "peers", "--detach", "--", "target"])?;
        attach_until(&handler, "ready")?;
        let out = ok(&["kill", "--signal", "TERM", &handler])?;
        must(
            out.contains(&format!("sent signal 15 to {handler} in")),
            "`rhizo kill --signal TERM` reaches a running cell",
            "`sent signal 15 to N in ...`",
        )?;
        let out = ok(&["attach", &handler])?;
        must(
            out.contains("SIGTERM from 0 uid 0 code 128") && out.contains(" exited 0"),
            "a cell's handler takes the host's SIGTERM, from nobody of its domain",
            "`SIGTERM from 0 uid 0 code 128` (SI_KERNEL), then `exited 0`",
        )?;
        let plain = detached(&["run", "idle", "--detach"])?;
        ok(&["kill", "--signal", "TERM", &plain])?;
        let out = ok(&["attach", &plain])?;
        must(
            out.contains(&format!("cell {plain} killed by signal 15")),
            "a cell without a handler ends by the host's SIGTERM, which its end names",
            "`cell N killed by signal 15`",
        )?;
        let held = detached(&["run", "idle", "--detach"])?;
        ok(&["suspend", &held])?;
        let out = ok(&["kill", "--signal", "TERM", &held])?;
        must(
            out.contains(&format!(
                "signal 15 pending in suspended {held} until resumed"
            )),
            "a suspended cell holds the host's signal, and the reply says so",
            "`signal 15 pending in suspended N until resumed`",
        )?;
        let file = files.join("held.rhz").to_string_lossy().into_owned();
        ok(&["save", &held, &file])?;
        ok(&["resume", &held])?;
        let out = ok(&["attach", &held])?;
        must(
            out.contains(&format!("cell {held} killed by signal 15")),
            "a held signal is delivered at the resume",
            "`cell N killed by signal 15`",
        )?;
        let out = ok(&["load", &file])?;
        let saved = out
            .split_once(" as suspended cell ")
            .and_then(|(_, rest)| rest.split(' ').next())
            .map(String::from)
            .ok_or_else(|| fail("`rhizo load` names the cell", "`as suspended cell N`"))?;
        ok(&["resume", &saved])?;
        let out = ok(&["attach", &saved])?;
        must(
            out.contains(&format!("cell {saved} killed by signal 15")),
            "a held signal is in the file `rhizo save` writes",
            "`cell N killed by signal 15`",
        )?;
        let parent = detached(&[
            "run",
            "idle",
            "--detach",
            "--mem",
            "32M",
            "--sockets",
            "2",
            "--cells",
            "1",
        ])?;
        let child = detached(&[
            "run",
            "idle",
            "--detach",
            "--parent",
            &parent,
            "--mem",
            "8M",
            "--sockets",
            "1",
            "--cells",
            "0",
        ])?;
        ok(&["suspend", &parent])?;
        let out = ok(&["kill", "--signal", "KILL", &parent, "--tree"])?;
        must(
            out.contains(&format!("sent signal 9 to {parent}")),
            "`rhizo kill --signal KILL --tree` ends a suspended parent at once and answers",
            "`sent signal 9 to N...`",
        )?;
        let out = ok(&["ps"])?;
        must(
            [&parent, &child].iter().all(|c| line_of(&out, c, "killed")),
            "the suspended parent and its running child are killed",
            "a `killed` line for each",
        )?;
        for c in [&handler, &plain, &held, &saved, &parent, &child] {
            ok(&["kill", c])?; // forget it
        }
        // A subtree of more cells than the audit ring holds records of
        // (64 KiB, about 780 of one per cell) takes one record, and a
        // denial just after it is still in the log. `SIGWINCH`, which
        // `idle` ignores, leaves them running.
        let wide = detached(&[
            "run",
            "idle",
            "--detach",
            "--mem",
            "152M",
            "--sockets",
            "0",
            "--cells",
            "800",
        ])?;
        let source = detached(&["run", "idle", "--detach", "--sockets", "0"])?;
        ok(&["freeze", &source])?;
        ok(&[
            "fork",
            &source,
            "800",
            "--parent",
            &wide,
            "--mem",
            "192K",
            "--sockets",
            "0",
            "--cells",
            "0",
        ])?;
        let out = ok(&["kill", "--signal", "WINCH", &wide, "--tree"])?;
        must(
            out.contains("sent signal 28 to ") && out.matches(", ").count() == 800,
            "`rhizo kill --signal --tree` reaches a subtree of 801 cells",
            "`sent signal 28 to` 801 cells",
        )?;
        let beyond = [
            "run",
            "idle",
            "--parent",
            &wide,
            "--mem",
            "1G",
            "--sockets",
            "0",
        ];
        let (ran, _) = rhizo_run(&beyond)?;
        must(
            !ran,
            "a child beyond its parent's budget is refused",
            "a failure",
        )?;
        let tail = |kind: &str, what: &str| -> Result<String> {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let out = ok(&["audit", "tail", "--kind", kind])?;
                if out.contains(what) || Instant::now() > deadline {
                    return Ok(out);
                }
                thread::sleep(Duration::from_millis(100));
            }
        };
        let under = format!("run under cell {wide}: ");
        let denied = tail("tree-denied", &under)?;
        must(
            denied.contains(&under),
            "a denial just after a signal to 801 cells is in the audit log",
            "a `tree-denied` line for `run under cell N`",
        )?;
        let whole = format!("signal 28 from the host to the subtree of cell {wide}: 801 sent");
        let signaled = tail("signaled", &whole)?;
        must(
            signaled.contains(&whole) && signaled.matches("signal 28 ").count() == 1,
            "a signal to a subtree is one audit record",
            &format!("one `signaled` line: `{whole}`"),
        )?;
        ok(&["kill", &wide, "--tree"])?;
        ok(&["kill", &source])?;
        // A CPU profile at `run` (change `add-cpu-profile`): `baseline`
        // runs where this CPU can hide features, and is refused with the
        // reason where it cannot (QEMU's emulation on x86_64).
        let (ran, out) = rhizo_run(&["run", "hello", "--cpu-profile", "baseline"])?;
        must(
            (ran && out.contains(" exited 0"))
                || (!ran && out.contains("this CPU cannot hide CPUID features from cells")),
            "`rhizo run --cpu-profile baseline` runs or says why this CPU cannot",
            "`exited 0`, or the refusal's reason",
        )?;
        refused(&["run", "hello", "--cpu-profile", "fast"])?;
        // The cell tree (protocol version 4, spec `control-plane`): an
        // agent, two helpers under it with egress `none`, and a cell of
        // another domain.
        let started = |out: String| {
            out.split("cell ")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .unwrap_or_default()
                .to_string()
        };
        let detached = |more: &[&str]| -> Result<String> {
            let mut words = vec!["run", "idle", "--detach"];
            words.extend_from_slice(more);
            ok(&words).map(started)
        };
        let agent = detached(&[
            "--label",
            "agent",
            "--mem",
            "64M",
            "--sockets",
            "8",
            "--cells",
            "4",
        ])?;
        let helper = |label: &'static str| {
            detached(&[
                "--parent",
                &agent,
                "--label",
                label,
                "--egress",
                "none",
                "--mem",
                "8M",
                "--sockets",
                "2",
                "--cells",
                "0",
            ])
        };
        let (tools, search) = (helper("tools")?, helper("search")?);
        let other = detached(&[])?;
        // A row of `ps --tree`: the cell, `indent` deep, with `what` in it.
        let row = |out: &str, id: &str, indent: usize, what: &[&str]| {
            out.lines().any(|l| {
                l.len() > indent
                    && l[..indent].trim().is_empty()
                    && l[indent..].split_whitespace().next() == Some(id)
                    && what.iter().all(|w| l.contains(w))
            })
        };
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, &agent, 0, &["agent", "mem 64M, 8 sockets, 4 cells"])
                && row(
                    &out,
                    &tools,
                    2,
                    &["tools", "none", "mem 8M, 2 sockets, 0 cells"],
                )
                && row(&out, &search, 2, &["search", "none", "mem 8M"])
                && row(
                    &out,
                    &other,
                    0,
                    &["idle", "mem up to 75% of free (default)"],
                ),
            "`rhizo ps --tree` shows both helpers indented under the agent with their egress \
             and limits, and what a cell without a memory limit may take",
            "the agent's row, then `tools` and `search` two spaces in, and `(default)`",
        )?;
        let refused_with = |words: &[&str], why: &str| -> Result {
            let (succeeded, out) = rhizo_run(words)?;
            must(
                !succeeded && out.contains(why),
                &format!("`rhizo {}` is refused with the reason", words.join(" ")),
                why,
            )
        };
        refused_with(&["run", "idle", "--parent", "99999"], "no such cell")?;
        refused_with(
            &[
                "run",
                "idle",
                "--parent",
                &agent,
                "--mem",
                "1G",
                "--sockets",
                "1",
                "--cells",
                "0",
            ],
            "free budget",
        )?;
        // Moves and policies.
        ok(&["reparent", &search, "--to", "root"])?;
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, &search, 0, &["search"]),
            "`rhizo reparent --to root` makes the helper a root",
            "its row not indented",
        )?;
        ok(&["reparent", &search, "--to", &agent])?;
        // Protocol 5: a CPU set on `reparent` to a root (this VM's one CPU
        // has none to give), and the adds waiting for the operator (none
        // yet).
        refused_with(
            &["reparent", &search, "--to", "root", "--cpus", "1"],
            "an exclusive CPU set for a root",
        )?;
        let out = ok(&["approvals"])?;
        must(
            out.contains("0 waiting"),
            "`rhizo approvals` lists the adds waiting for the operator",
            "`0 waiting`",
        )?;
        for answer in ["approve", "deny"] {
            refused_with(
                &[answer, "7"],
                "no add waits for the operator as approval 7",
            )?;
        }
        modules_part(&ModulesPart {
            ok: &ok,
            must: &must,
            refused_with: &refused_with,
            started: &started,
            files: &files,
            rhizo,
            state: &state,
        })?;
        ok(&["policy", &agent, "--egress", "tcp:10.0.2.2:9"])?;
        ok(&[
            "policy",
            &tools,
            "--egress",
            "tcp:10.0.2.2:9",
            "--mem",
            "4M",
        ])?;
        refused_with(&["policy", &tools, "--egress", "full"], "not allowed")?;
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, &tools, 2, &["tcp:10.0.2.2/32:9", "mem 4M"]),
            "`rhizo policy` narrows the helper's egress and limits",
            "`tcp:10.0.2.2/32:9` and `mem 4M` in its row",
        )?;
        // The subtree as one.
        let out = ok(&["suspend", &agent, "--tree"])?;
        must(
            [&agent, &tools, &search]
                .iter()
                .all(|c| out.contains(c.as_str())),
            "`rhizo suspend --tree` suspends the agent and both helpers",
            "the three cells",
        )?;
        let out = ok(&["ps"])?;
        must(
            [&agent, &tools, &search]
                .iter()
                .all(|c| line_of(&out, c, "suspended"))
                && line_of(&out, &other, "running"),
            "the subtree is suspended, the other domain runs on",
            "`suspended` for the three, `running` for the other",
        )?;
        ok(&["resume", &agent, "--tree"])?;
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, &tools, 2, &["running", "tools"]) && row(&out, &agent, 0, &["running"]),
            "`rhizo resume --tree` resumes them where they were",
            "the helpers running under the agent",
        )?;
        // A save writes the limits as they are now, not as they were at
        // the suspension (design D5 of `add-budgets-v2`).
        let narrowed = detached(&["--mem", "32M"])?;
        ok(&["suspend", &narrowed])?;
        ok(&["policy", &narrowed, "--mem", "16M"])?;
        let file = files.join("narrowed.rhz").to_string_lossy().into_owned();
        ok(&["save", &narrowed, &file])?;
        ok(&["kill", &narrowed])?;
        let out = ok(&["load", &file])?;
        let loaded = out
            .split_once(" as suspended cell ")
            .and_then(|(_, rest)| rest.split(' ').next())
            .map(String::from)
            .ok_or_else(|| fail("`rhizo load` names the cell", "`as suspended cell N`"))?;
        ok(&["resume", &loaded])?;
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, &loaded, 0, &["mem 16M"]),
            "a suspended cell's limits changed before `rhizo save` reach its file",
            "`mem 16M` in the loaded cell's row",
        )?;
        ok(&["kill", &loaded])?;
        // Publishing templates (spec `control-plane`, design D21 of
        // `add-cell-hierarchy`): copies of a template placed in other
        // domains share its memory once it is published, and are full
        // copies once it is withdrawn; a fork as a root stays in its
        // domain and shares it anyway.
        let free_mib = || -> Result<f64> {
            let out = ok(&["stats"])?;
            out.split("memory: ")
                .nth(1)
                .and_then(|rest| rest.split(" MiB free").next())
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| fail("`rhizo stats` gives free memory", "`memory: N MiB free`"))
        };
        let start = free_mib()?;
        let held = ok(&["run", "scoped", "--detach", "--", "hold", "16"]).map(started)?;
        // Its memory is taken when it is mapped, before it is written: a
        // cell frozen in between has copies that go on writing.
        attach_until(&held, "ready")?;
        must(
            start - free_mib()? >= 15.0,
            "the template's cell writes its 16 MiB",
            "16 MiB taken",
        )?;
        ok(&["freeze", &held])?;
        refused_with(&["publish", &other], "not a template")?;
        // Reserved roots the machine holds together (design D4: admitted
        // against its memory, with the agent).
        let domain = || detached(&["--mem", "32M", "--sockets", "2", "--cells", "4"]);
        let (a, b, c) = (domain()?, domain()?, domain()?);
        // Memory one copy placed under `parent` takes, in MiB. A copy takes
        // its frames out of what its parent's limit sets aside, which is not
        // free already. So both limits are brought down to about what the
        // cells hold whenever the free memory is read, and at most 2 MiB are
        // set aside: a limit below what the copy holds is refused.
        let limit = |cell: &str, mem: &str| ok(&["policy", cell, "--mem", mem]).map(drop);
        let copy_under = |parent: &str| -> Result<(String, f64)> {
            limit(parent, "64K")?;
            let before = free_mib()?;
            limit(parent, "32M")?;
            let out = ok(&[
                "fork",
                &held,
                "--parent",
                parent,
                "--mem",
                "24M",
                "--sockets",
                "1",
                "--cells",
                "0",
            ])?;
            let copy = out.split(['[', ']']).nth(1).unwrap_or_default().to_string();
            if rhizo_run(&["policy", &copy, "--mem", "2M"])?.0 {
                limit(parent, "2112K")?;
            } else {
                limit(&copy, "18M")?;
                limit(parent, "18496K")?;
            }
            Ok((copy, before - free_mib()?))
        };
        let before = free_mib()?;
        let out = ok(&["fork", &held])?;
        let root_copy = out.split(['[', ']']).nth(1).unwrap_or_default().to_string();
        must(
            before - free_mib()? < 4.0,
            "a copy of an unpublished template as a root stays in its domain and shares it",
            "less than 4 MiB",
        )?;
        ok(&["kill", &root_copy])?;
        ok(&["publish", &held])?;
        let (in_a, took_a) = copy_under(&a)?;
        let (in_b, took_b) = copy_under(&b)?;
        must(
            took_a < 4.0 && took_b < 4.0,
            "copies of a published template in two other domains share its 16 MiB",
            "less than 4 MiB each",
        )?;
        ok(&["withdraw", &held])?;
        refused_with(&["withdraw", &held], "not published")?;
        let (in_c, took_c) = copy_under(&c)?;
        must(
            took_c >= 15.0,
            "after `rhizo withdraw` a copy placed in another domain is a full copy",
            "16 MiB more",
        )?;
        for cell in [&in_a, &in_b, &in_c, &a, &b, &c, &held] {
            ok(&["kill", cell])?;
        }
        // Scoped access: a client of a socket scoped to the agent kills
        // the agent's child, and is refused the cell of another domain,
        // and a rule with a prefix over 32 (spec `control-plane`).
        let id = |s: &str| s.parse::<u32>().unwrap_or(0);
        let scope = Scope::start(rhizo, &state, id(&agent))?;
        let scoped = (|| -> Result<Vec<Message>> {
            let mut stream = scope.connect()?;
            scoped_transfers(
                rhizo,
                (&state, vmm),
                &mut stream,
                [id(&agent), id(&search), id(&other)],
                &free_mib,
            )?;
            let wide = Request::Run(Run {
                image: b"idle".to_vec(),
                placement: Placement {
                    parent: id(&agent),
                    egress: rhizo_control::Egress::Rules(vec![rhizo_control::Rule {
                        proto: rhizo_control::Proto::Tcp,
                        addr: [10, 0, 2, 2],
                        prefix: 33,
                        lo: 9,
                        hi: 9,
                        opens: false,
                    }]),
                    ..Placement::root()
                },
                ..Run::default()
            });
            let requests = [Request::Kill(id(&tools)), Request::Kill(id(&other)), wide];
            let mut replies = Vec::new();
            for (k, request) in requests.iter().enumerate() {
                stream
                    .write_all(&request.encode(k as u32 + 1))
                    .map_err(|e| e.to_string())?;
                replies.push(read_reply(&mut stream, k as u32 + 1)?);
            }
            Ok(replies)
        })();
        drop(scope);
        let replies = scoped.map_err(|e| fail(&e, "replies on the scoped socket"))?;
        let refused_because = |m: &Message, error: rhizo_control::Error, why: &str| {
            matches!(m, Message::Failed { error: e, message, .. }
                if *e == error && String::from_utf8_lossy(message).contains(why))
        };
        must(
            matches!(replies[0], Message::Done { .. })
                && refused_because(&replies[1], rhizo_control::Error::Denied, "outside")
                && refused_because(&replies[2], rhizo_control::Error::Invalid, "prefix 33"),
            &format!("scoped to {agent}: kill {tools}, kill {other}, a rule /33: {replies:?}"),
            "the first done, the second refused as outside, the third with `prefix 33`",
        )?;
        let big = ok(&[
            "run", "scoped", "--detach", "--mem", "64M", "--cells", "1", "--", "hold", "16",
        ])
        .map(started)?;
        attach_until(&big, "ready")?;
        slow_clients(rhizo, &state, &ok, id(&big))
            .map_err(|e| fail(&e, "a scoped client's pace holds up nobody"))?;
        // Both refusals are in the audit log, which `rhizo audit tail`
        // shows, and its chain holds (design D18 of `add-cell-hierarchy`).
        // The kernel sends records unasked, right after the reply.
        let scope_denial = format!("kill cell {other}, scoped to cell {agent}");
        let widening = format!("policy cell {tools}: it widens");
        let deadline = Instant::now() + Duration::from_secs(10);
        let out = loop {
            let out = ok(&["audit", "tail"])?;
            let seen = out.lines().any(|l| {
                l.contains("scope-denied")
                    && l.contains(&format!("cell {agent} "))
                    && l.contains(&scope_denial)
            }) && out
                .lines()
                .any(|l| l.contains("tree-denied") && l.contains(&widening));
            if seen || Instant::now() > deadline {
                break out;
            }
            thread::sleep(Duration::from_millis(100));
        };
        must(
            out.lines()
                .any(|l| l.contains("scope-denied") && l.contains(&scope_denial)),
            "`rhizo audit tail` shows the scoped kill refused, naming the scope's cell",
            &format!("a `scope-denied` line for cell {agent} with `{scope_denial}`"),
        )?;
        must(
            out.lines()
                .any(|l| l.contains("tree-denied") && l.contains(&widening)),
            "`rhizo audit tail` shows the widening policy refused",
            &format!("a `tree-denied` line with `{widening}`"),
        )?;
        // A scoped transfer names where the kernel connected (design D3 of
        // `scoped-transfers`).
        let went = format!("save cell {search}, scoped to cell {agent}, to ");
        let to = out.lines().find_map(|l| l.split_once(&went));
        must(
            to.is_some_and(|(_, to)| to.trim().parse::<std::net::SocketAddrV4>().is_ok()),
            "`rhizo audit tail` shows where a scoped save went, and no token",
            &format!("`{went}`, an address and a port, and nothing after them"),
        )?;
        let out = ok(&["audit", "tail", "--kind", "scope-denied"])?;
        must(
            !out.is_empty() && out.lines().all(|l| l.contains("scope-denied")),
            "`rhizo audit tail --kind scope-denied` shows only those",
            "only `scope-denied` lines",
        )?;
        let out = ok(&["audit", "verify"])?;
        must(
            out.contains("chain intact"),
            "`rhizo audit verify` finds the chain intact",
            "`chain intact`",
        )?;
        let out = ok(&["ps"])?;
        must(
            line_of(&out, &tools, "killed") && line_of(&out, &other, "running"),
            "the scoped kill ended the child, and the other domain's cell runs on",
            "`killed` for the helper, `running` for the other",
        )?;
        refused_with(&["freeze", &tools], "it was killed")?;
        // No new cell of a scoped client leaves the subtree when its parent
        // ends; one the operator started so does. After the audit's checks:
        // these refusals would fold into the one above.
        let run_under = |parent: &str, more: &[&str]| -> Result<u32> {
            let small = [
                "run",
                "idle",
                "--parent",
                parent,
                "--sockets",
                "0",
                "--detach",
            ];
            ok(&[&small[..], more].concat()).map(|out| id(&started(out)))
        };
        let operator = || -> Result<(u32, u32)> {
            let above = run_under(&agent, &["--mem", "8M", "--cells", "1"])?;
            let promote = ["--mem", "4M", "--cells", "0", "--on-parent-end", "promote"];
            Ok((above, run_under(&above.to_string(), &promote)?))
        };
        let scope = Scope::start(rhizo, &state, id(&agent))?;
        let leaver = scope
            .connect()
            .and_then(|mut stream| scoped_promotions(&mut stream, id(&agent), &operator))
            .map_err(|e| {
                fail(
                    &e,
                    "refused as denied, and the operator's promotion as before",
                )
            })?;
        drop(scope);
        let out = ok(&["ps"])?;
        must(
            line_of(&out, &leaver.to_string(), "running"),
            "a cell the operator started with `--on-parent-end promote` outlives its parent",
            &format!("a line `{leaver} running ...`"),
        )?;
        ok(&["kill", &leaver.to_string()])?;
        // The whole subtree ends.
        ok(&["kill", &agent, "--tree"])?;
        let out = ok(&["ps"])?;
        must(
            line_of(&out, &agent, "killed") && line_of(&out, &search, "killed"),
            "`rhizo kill --tree` ends the agent and its helper",
            "`killed` for both",
        )?;
        for c in [&agent, &tools, &search] {
            ok(&["kill", c])?; // forget it
        }
        ok(&["kill", &other])?;
        waiting_loads(rhizo, &state, &ok).map_err(|e| fail(&e, "what waits is bounded"))?;
        let idle = || -> Result<u32> {
            let limits = ["--mem", "32M", "--cells", "20", "--sockets", "0"];
            cell_in(&ok(&[&["run", "idle", "--detach"], &limits[..]].concat())?)
        };
        let roots = [idle()?, idle()?, idle()?];
        let longest = busy::loads_hold_few_places(vmm, &state, roots)
            .map_err(|e| fail(&e, "loads that do not move hold up no other scope"))?;
        report::text(&format!(
            "  longest wait for a scoped `list` beside two scopes' loads: {longest:?}"
        ));
        for root in roots {
            ok(&["kill", &root.to_string()])?;
        }
        usage::cells_use(rhizo, &state, &ok)
            .map_err(|e| fail(&e, "`rhizo stats` shows what each cell uses"))?;
        long_lists(rhizo, &state, &ok).map_err(|e| fail(&e, "a long list comes whole"))?;
        ended_rows(rhizo, &state, &ok).map_err(|e| fail(&e, "each domain keeps its share"))?;
        // Host grants (spec `control-plane`, "Grant and revoke from the
        // host", task 2.7 of `add-cell-hierarchy`). Every cell waits for
        // its entry to appear, so nothing hangs on the order things run.
        let handles = |words: &[&str]| -> Result<String> {
            let mut all = vec!["run", "handles", "--detach", "--"];
            all.extend_from_slice(words);
            ok(&all).map(started)
        };
        let granted = |out: &str| -> Result<Vec<String>> {
            let ids: Vec<String> = out
                .lines()
                .filter_map(|l| l.strip_prefix("granted "))
                .filter_map(|rest| rest.split(' ').next())
                .map(String::from)
                .collect();
            if ids.is_empty() {
                return Err(fail(
                    "`rhizo grant` names its grants",
                    "`granted G to cell N: ...`",
                ));
            }
            Ok(ids)
        };
        // A handle on a cell: the holder connects through it once a
        // second one, `go`, tells it to.
        let served = handles(&["serve"])?;
        let client = handles(&["await", "cell/go", "client", "server"])?;
        refused(&[
            "grant", "cell", &client, "--to", &client, "--rights", "control", "--label", "me",
        ])?;
        refused(&[
            "grant", "cell", &served, "--to", "99999", "--rights", "message", "--label", "x",
        ])?;
        refused(&[
            "grant", "cell", &served, "--to", &client, "--rights", "message", "--label", "a/b",
        ])?;
        let out = ok(&[
            "grant", "cell", &served, "--to", &client, "--rights", "message", "--label", "server",
        ])?;
        let g = granted(&out)?.remove(0);
        let entry = format!("cell {served} [message] as /run/rhizo/cell/server");
        must(
            out.contains(&format!("granted {g} to cell {client}: {entry}")),
            "`rhizo grant cell` reports the grant",
            &format!("`granted {g} to cell {client}: {entry}`"),
        )?;
        refused(&[
            "grant", "cell", &served, "--to", &client, "--rights", "observe", "--label", "server",
        ])?;
        let out = ok(&["grants", &client])?;
        must(
            out.lines().any(|l| {
                l.split_whitespace()
                    .take(3)
                    .eq([g.as_str(), client.as_str(), "host"])
                    && l.contains(&entry)
            }),
            "`rhizo grants N` lists the grant the host made",
            &format!("a row `{g} {client} host - {entry}`"),
        )?;
        let out = ok(&[
            "grant", "cell", &served, "--to", &client, "--rights", "observe", "--label", "spare",
        ])?;
        let spare = granted(&out)?.remove(0);
        ok(&["revoke", &spare])?;
        refused(&["revoke", &spare])?;
        let out = ok(&["grants", &client])?;
        must(
            out.contains(&entry) && !out.contains("/run/rhizo/cell/spare"),
            "a revoked grant leaves the table, and the others stay",
            &format!("`{entry}` and no `spare`"),
        )?;
        ok(&[
            "grant", "cell", &served, "--to", &client, "--rights", "observe", "--label", "go",
        ])?;
        let out = ok(&["attach", &client])?;
        must(
            out.contains("reply pong\n") && out.contains(" exited 0"),
            "a cell granted a handle by the host reaches the cell through it",
            "`reply pong` and `exited 0`",
        )?;
        let out = ok(&["attach", &served])?;
        must(
            out.contains("got ping\n") && out.contains("closed\n"),
            "the cell the handle names gets the message",
            "`got ping` and `closed`",
        )?;
        // A channel between two cells: a message each way, then the host
        // revokes it and both ends read end of file.
        let (a, b) = (
            handles(&["await", "chan/link", "talk", "link"])?,
            handles(&["await", "chan/link", "reply", "link"])?,
        );
        refused(&["grant", "channel", &a, &a, "--label", "link"])?;
        let out = ok(&["grant", "channel", &a, &b, "--label", "link"])?;
        let ends = granted(&out)?;
        must(
            ends.len() == 2 && out.contains("[send,receive] as /run/rhizo/chan/link"),
            "`rhizo grant channel` grants one end to each cell",
            "two `granted` lines, each `[send,receive] as /run/rhizo/chan/link`",
        )?;
        let attached = std::cell::RefCell::new(String::new());
        let talked = (|| -> Result<String> {
            let mut talk = Chat::start(rhizo, &state, &["attach", &a], &attached)?;
            talk.until("reply pong")?;
            if !rhizo_run(&["revoke", &ends[0]])?.0 {
                return Err("`rhizo revoke` failed".into());
            }
            talk.until("then eof")?;
            Ok(talk.finish()?.1)
        })();
        // Not the chat's lines, which the transcript checks below read.
        log.borrow_mut()
            .push_str(&attached.borrow().replace("chat| ", "attach| "));
        let rest = talked.map_err(|e| {
            fail(
                &e,
                "`reply pong`, then `then eof` once the host revokes the channel",
            )
        })?;
        must(
            rest.contains(" exited 0"),
            "the talking end ends once the channel is revoked",
            "`exited 0`",
        )?;
        let out = ok(&["attach", &b])?;
        must(
            out.contains("got ping\nthen eof\n") && out.contains(" exited 0"),
            "the other end got the message and read end of file after the revocation",
            "`got ping`, `then eof` and `exited 0`",
        )?;
        let out = ok(&["grants"])?;
        must(
            !out.lines().any(|l| {
                let holder = l.split_whitespace().nth(1);
                holder == Some(a.as_str()) || holder == Some(b.as_str())
            }),
            "revoking one end of a host channel leaves neither cell a grant",
            &format!("no grant held by cells {a} and {b}"),
        )?;
        let out = ok(&["audit", "tail", "--kind", "granted"])?;
        must(
            out.contains(&format!("grant {g}: a handle on cell")),
            "`rhizo audit tail` shows the grants the host made",
            &format!("a `granted` line with `grant {g}`"),
        )?;
        let out = ok(&["audit", "tail", "--kind", "revoked"])?;
        must(
            out.contains(&format!("grant {spare} ")),
            "`rhizo audit tail` shows the revocations",
            &format!("a `revoked` line with `grant {spare}`"),
        )?;
        ports::through_rhizo(&rhizo_run, &must, &state)?;
        broker_key(&must, &state)?;
        accelerators(&ok, &must, vmm)?;
        // A loaded cell holds no handle until the host binds its labels
        // (spec `snapshots`): saved holding `server`, it is loaded without
        // a binding, then with `--bind server=S:message`, the right its
        // file asks for: without it the load is refused (change
        // `bind-states-the-rights`). `go` starts each.
        let server = handles(&["serve"])?;
        let saved = handles(&["await", "cell/go", "client", "server"])?;
        ok(&[
            "grant",
            "cell",
            &server,
            "--to",
            &saved,
            "--rights",
            "message,control",
            "--label",
            "server",
        ])?;
        ok(&["suspend", &saved])?;
        let file = files.join("bound.rhz").to_string_lossy().into_owned();
        ok(&["save", &saved, &file])?;
        ok(&["kill", &saved])?;
        refused(&[
            "load",
            &file,
            "--bind",
            &format!("nothing={server}:message"),
        ])?;
        refused(&["load", &file, "--bind", "server=99999:message"])?;
        refused_with(
            &["load", &file, "--bind", &format!("server={server}")],
            "the file asks for message,control, and observe was given",
        )?;
        let loaded = |words: &[&str]| -> Result<String> {
            let mut all = vec!["load", file.as_str()];
            all.extend_from_slice(words);
            let out = ok(&all)?;
            if let ["--bind", binding] = words {
                let to = binding.split(['=', ':']).nth(1).unwrap_or_default();
                let line =
                    format!("server on cell {to}: message (the file asked for message,control)\n");
                must(
                    out.contains(&line),
                    "`rhizo load --bind` says the rights given and those the file asked for",
                    &line,
                )?;
            }
            out.split_once(" as suspended cell ")
                .and_then(|(_, rest)| rest.split(' ').next())
                .map(String::from)
                .ok_or_else(|| fail("`rhizo load` names the cell", "`as suspended cell N`"))
        };
        let go = |cell: &str| -> Result<String> {
            ok(&[
                "grant", "cell", &server, "--to", cell, "--rights", "observe", "--label", "go",
            ])?;
            ok(&["attach", cell])
        };
        let unbound = loaded(&[])?;
        ok(&["resume", &unbound])?;
        let out = go(&unbound)?;
        must(
            out.contains("connect -2\n"),
            "a cell loaded without a binding holds no handle",
            "`connect -2` (no entry `cell/server`)",
        )?;
        let binding = format!("server={server}:message,signal");
        let bound = loaded(&["--bind", &binding])?;
        let out = ok(&["grants"])?;
        must(
            !out.lines()
                .any(|l| l.split_whitespace().nth(1) == Some(bound.as_str())),
            "a binding applies when the loaded cell is resumed",
            &format!("no grant held by cell {bound} before its resume"),
        )?;
        ok(&["resume", &bound])?;
        let out = ok(&["grants"])?;
        must(
            out.lines().any(|l| {
                l.split_whitespace().nth(1) == Some(bound.as_str())
                    && l.contains(&format!("cell {server} [message] as "))
            }),
            "a bound handle has the rights `rhizo load` said, and no other the file asked for",
            &format!("cell {bound} holding `cell {server} [message]`"),
        )?;
        let out = go(&bound)?;
        must(
            out.contains("reply pong\n"),
            "`rhizo load --bind` gives the loaded cell its handle again",
            "`reply pong`",
        )?;
        ok(&["attach", &server])?;
        // A binding whose cell ended before the resume: the resume is
        // refused and the cell stays suspended, holding nothing.
        let gone = detached(&[])?;
        let late = loaded(&["--bind", &format!("server={gone}:message")])?;
        ok(&["kill", &gone])?;
        refused(&["resume", &late])?;
        let out = ok(&["ps"])?;
        must(
            line_of(&out, &late, "suspended"),
            "a loaded cell whose binding fails at its resume is suspended again",
            &format!("a line `{late} suspended ...`"),
        )?;
        for c in [
            &served, &server, &client, &a, &b, &unbound, &bound, &gone, &late,
        ] {
            ok(&["kill", c])?; // forget it
        }
        let _ = std::fs::remove_file(&file);
        // A subtree in one file (spec `control-plane`, "Saving a subtree"
        // and "Loading a subtree", task 2.7a of `add-cell-hierarchy`): a
        // cell and its child joined by a host channel, the parent's `ping`
        // queued on it while the child waits for its `go`. The child is
        // promoted at its parent's end (a policy the file keeps), so it
        // ends on its own whichever of the two reads the channel's end
        // first.
        let member = |place: &[&str], mode: &[&str]| -> Result<String> {
            let mut all = vec!["run", "handles", "--detach"];
            all.extend_from_slice(place);
            all.push("--");
            all.extend_from_slice(mode);
            ok(&all).map(started)
        };
        let parent = member(
            &["--mem", "64M", "--sockets", "8", "--cells", "4"],
            &["await", "chan/link", "talk", "link"],
        )?;
        let child = member(
            &[
                "--parent",
                &parent,
                "--mem",
                "16M",
                "--sockets",
                "4",
                "--cells",
                "0",
                "--on-parent-end",
                "promote",
            ],
            &["await", "cell/go", "reply", "link"],
        )?;
        // `rhizo attach` while each step acts, then reads up to its line;
        // with `to_end`, to the cell's end. Its lines go to the log, not as
        // the chat's, which the transcript checks below read.
        type Step<'a> = (&'a dyn Fn() -> Result, &'a str);
        let attach = |cell: &str, steps: &[Step], to_end: bool| {
            let attached = std::cell::RefCell::new(String::new());
            let seen = (|| -> Result<String> {
                let mut watch = Chat::start(rhizo, &state, &["attach", cell], &attached)?;
                let mut seen = String::new();
                for (act, end) in steps {
                    act()?;
                    seen += &watch.until(end)?;
                }
                if to_end {
                    seen += &watch.finish()?.1;
                }
                Ok(seen)
            })();
            log.borrow_mut()
                .push_str(&attached.borrow().replace("chat| ", "attach| "));
            seen
        };
        let grant_link = || ok(&["grant", "channel", &parent, &child, "--label", "link"]).map(drop);
        attach(&parent, &[(&grant_link, "sent")], false)
            .map_err(|e| fail(&e, "`sent` once the parent's `ping` is on the channel"))?;
        let bundle = files.join("tree.rhz");
        let bundle_path = bundle.to_string_lossy().into_owned();
        refused_with(
            &["save", &parent, &bundle_path, "--tree"],
            &format!("cell {parent} of the subtree is not suspended"),
        )?;
        must(
            !bundle.exists(),
            "a refused `rhizo save --tree` writes no file",
            "no file",
        )?;
        ok(&["suspend", &parent, "--tree"])?;
        let out = ok(&["save", &parent, &bundle_path, "--tree"])?;
        must(
            out.contains(&format!("saved {parent} to {bundle_path} (")),
            "`rhizo save --tree` reports the file",
            &format!("`saved {parent} to {bundle_path} (...)`"),
        )?;
        ok(&["kill", &parent, "--tree"])?;
        for c in [&parent, &child] {
            ok(&["kill", c])?; // forget it
        }
        let rows = |out: String| -> Vec<String> {
            out.lines()
                .filter(|l| l.starts_with(|c: char| c.is_ascii_digit()))
                .map(String::from)
                .collect()
        };
        let before = rows(ok(&["ps"])?);
        refused_with(&["load", &bundle_path, "--template"], "a subtree's file")?;
        let mut damaged = std::fs::read(&bundle).map_err(|e| e.to_string())?;
        let at = damaged.len() / 2;
        damaged[at] ^= 1;
        let damaged_path = files.join("damaged-tree.rhz");
        std::fs::write(&damaged_path, &damaged).map_err(|e| e.to_string())?;
        refused_with(
            &["load", &damaged_path.to_string_lossy()],
            "checksum mismatch",
        )?;
        must(
            rows(ok(&["ps"])?) == before,
            "a refused bundle loads no cell",
            "the same cells in `rhizo ps` as before",
        )?;
        let out = ok(&["load", &bundle_path])?;
        let loaded: Vec<String> = out
            .split_once(" as running cells [")
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(ids, _)| ids.split(", ").map(String::from).collect())
            .unwrap_or_default();
        let [p, c] = &loaded[..] else {
            return Err(fail(
                "`rhizo load` of a subtree's file names its two cells",
                "`as running cells [P, C]`",
            ));
        };
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, p, 0, &["running"]) && row(&out, c, 2, &["running"]),
            "a loaded subtree keeps the child under its parent",
            &format!("`{p}` running, then `{c}` running two spaces in"),
        )?;
        let out = ok(&["grants"])?;
        let ends_of = |cell: &str| {
            out.lines()
                .filter(|l| {
                    l.contains("/run/rhizo/chan/link") && l.split_whitespace().nth(1) == Some(cell)
                })
                .count()
        };
        must(
            ends_of(p) == 1 && ends_of(c) == 1,
            "each loaded member holds its end of the channel under one grant from the host",
            "one `chan/link` grant held by each",
        )?;
        let go = || -> Result {
            ok(&[
                "grant", "cell", p, "--to", c, "--rights", "observe", "--label", "go",
            ])
            .map(drop)
        };
        // Both ends end once the host revokes the grants on them.
        let revoke = || -> Result {
            let out = ok(&["grants"])?;
            for l in out.lines().filter(|l| l.contains("/run/rhizo/chan/link")) {
                let w: Vec<&str> = l.split_whitespace().collect();
                if w.len() > 1 && (w[1] == p || w[1] == c) {
                    rhizo_run(&["revoke", w[0]])?; // one may have gone with another
                }
            }
            Ok(())
        };
        let out = attach(p, &[(&go, "reply pong"), (&revoke, "then eof")], true).map_err(|e| {
            fail(
                &e,
                "`reply pong` once the loaded child has its `go`, then `then eof`",
            )
        })?;
        must(
            out.contains("reply pong\nthen eof\n") && out.contains(" exited 0"),
            "the loaded parent read the answer over the channel kept in the file",
            "`reply pong`, `then eof` and `exited 0`",
        )?;
        let out = ok(&["attach", c])?;
        must(
            out.contains("got ping\nthen eof\n") && out.contains(" exited 0"),
            "the loaded child read the message queued in the file",
            "`got ping`, `then eof` and `exited 0`",
        )?;
        for cell in [p, c] {
            ok(&["kill", cell])?; // forget it
        }
        let _ = std::fs::remove_file(&bundle);
        let _ = std::fs::remove_file(&damaged_path);
        // The deny floor (spec `networking`, "Host services behind the
        // gateway"): a cell allowed everywhere connects to the host's other
        // service and to the model endpoint, as the guest reaches them; the
        // first is refused, the second carved out, and the refusal is
        // audited.
        let host = crate::hostnet::host_address(vmm);
        let (service, endpoint) = (
            format!("{host}:{service_port}"),
            format!("{host}:{model_port}"),
        );
        let out = ok(&[
            "run",
            "reach",
            "--egress",
            "any:0.0.0.0/0:0-65535",
            "--",
            &service,
            &endpoint,
        ])?;
        must(
            out.contains("DC\n") && out.contains(" exited 0"),
            "a cell with egress 0.0.0.0/0 reaches the model endpoint but no other host service",
            "`DC` (denied, then connected) and `exited 0`",
        )?;
        let denied = format!("tcp {service}");
        let deadline = Instant::now() + Duration::from_secs(10);
        let out = loop {
            let out = ok(&["audit", "tail", "--kind", "egress-denied"])?;
            if out.contains(&denied) || Instant::now() > deadline {
                break out;
            }
            thread::sleep(Duration::from_millis(100));
        };
        must(
            out.lines()
                .any(|l| l.contains("egress-denied") && l.contains(&denied)),
            "`rhizo audit tail` shows the floor's refusal",
            &format!("an `egress-denied` line with `{denied}`"),
        )?;
        // `--egress model` naming another endpoint, as `rhizo chat --llm`
        // does, opens exactly that one, for that cell: the floor stays
        // shut for another allowed everywhere while it runs, and unchanged.
        let llm = format!("http://{bind}:{service_port}");
        let out = ok(&[
            "run", "reach", "--egress", "model", "--llm", &llm, "--", &service, &endpoint,
        ])?;
        must(
            out.contains("CD\n"),
            "`--egress model --llm` opens its endpoint in the floor, and allows only it",
            "`CD` (connected, then denied by its policy)",
        )?;
        let out = ok(&[
            "run",
            "idle",
            "--detach",
            "--egress",
            "full,model",
            "--llm",
            &llm,
        ])?;
        let holder = started(out);
        let opens = format!("tcp:{host}/32:{service_port} (opens the deny floor)");
        must(
            ok(&["ps", "--tree"])?.contains(&opens),
            "`rhizo ps --tree` shows what a cell opens of the floor",
            &format!("a row with `{opens}`"),
        )?;
        let out = ok(&[
            "run", "reach", "--egress", "full", "--", &service, &endpoint,
        ])?;
        must(
            out.contains("DC\n"),
            "another cell's opening opens nothing for a cell with egress `full`",
            "`DC` (denied by the floor, then connected)",
        )?;
        ok(&["kill", &holder])?;
        let full = started(ok(&["run", "idle", "--detach", "--egress", "full"])?);
        refused(&[
            "run", "idle", "--parent", &full, "--egress", "model", "--llm", &llm,
        ])?;
        ok(&["kill", &full])?;
        let out = ok(&["audit", "tail", "--kind", "floor"])?;
        must(
            !out.contains(&format!("tcp:{host}/32:{service_port}-{service_port}")),
            "an endpoint opened for a cell leaves the VM's floor unchanged",
            "no `floor` line naming it",
        )?;
        // The package proxy (design D5 of `add-cell-modules`): the floor
        // keeps it from every cell but a builder, whose egress is the
        // proxy alone.
        let proxy_at = format!("{host}:{proxy_port}");
        let out = ok(&[
            "run",
            "reach",
            "--egress",
            "any:0.0.0.0/0:0-65535",
            "--",
            &proxy_at,
        ])?;
        must(
            out.contains("D\n") && out.contains(" exited 0"),
            "a cell allowed everywhere cannot reach the package proxy",
            "`D` (denied) and `exited 0`",
        )?;
        let out = ok(&[
            "run",
            "reach",
            "--builder",
            "--",
            &proxy_at,
            &endpoint,
            &service,
        ])?;
        must(
            out.contains("CDD\n") && out.contains(" exited 0"),
            "a builder reaches the package proxy and nothing else, the model endpoint neither",
            "`CDD` (connected, then denied twice) and `exited 0`",
        )?;
        refused_with(
            &[
                "run",
                "reach",
                "--builder",
                "--egress",
                "any:0.0.0.0/0:0-65535",
            ],
            "--builder: a builder is a root whose egress is the package proxy alone",
        )?;
        // Budgets v2 (decision 5 of `add-budgets-v2`): a cell run with
        // `--egress full --net-rate` tries the card from its first
        // instruction and reaches it only once its budget is set: the
        // `limits` record comes before the `policy` that opens its egress.
        let id_of = |out: &str| {
            out.split("cell ")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .filter(|id| id.parse::<u32>().is_ok())
                .map(str::to_string)
                .ok_or_else(|| fail("`rhizo run` names the cell", "`cell N started`"))
        };
        let out = ok(&[
            "run",
            "reach",
            "--egress",
            "full",
            "--net-rate",
            "1M",
            "--net-conns",
            "4",
            "--",
            "until",
            &endpoint,
        ])?;
        must(
            out.contains("C\n") && out.contains(" exited 0"),
            "a cell run with `--egress full --net-rate` reaches the card",
            "`C` (connected, perhaps after `D`) and `exited 0`",
        )?;
        // Records name the kernel's cell: the last `policy` line is this
        // run's, and a `limits` line of the same cell comes before it.
        let trail = ok(&["audit", "tail"])?;
        let lines: Vec<&str> = trail.lines().collect();
        fn kind_cell(l: &str) -> (Option<&str>, Option<&str>) {
            let w: Vec<&str> = l.split_whitespace().collect();
            let cell = w
                .iter()
                .position(|&x| x == "cell")
                .and_then(|i| w.get(i + 1));
            (w.get(2).copied(), cell.copied())
        }
        let policy = lines.iter().rposition(|l| kind_cell(l).0 == Some("policy"));
        let limits_first = policy.is_some_and(|p| {
            let cell = kind_cell(lines[p]).1;
            lines[..p]
                .iter()
                .any(|l| kind_cell(l) == (Some("limits"), cell) && l.contains("NetBudget"))
        });
        must(
            limits_first,
            "`rhizo run` sets the budget before it opens the egress",
            &format!("a `limits` line with the budget before the cell's `policy` line:\n{trail}"),
        )?;
        // Killed at its deadline, with an `expired` record.
        let out = ok(&[
            "run",
            "idle",
            "--detach",
            "--deadline",
            "1s",
            "--on-deadline",
            "kill",
        ])?;
        let doomed = id_of(&out)?;
        thread::sleep(Duration::from_secs(1));
        let deadline = Instant::now() + Duration::from_secs(10);
        let killed = |out: &str| {
            out.lines().any(|l| {
                l.split_whitespace().next() == Some(doomed.as_str()) && l.contains("killed")
            })
        };
        let out = loop {
            let out = ok(&["ps"])?;
            if killed(&out) || Instant::now() > deadline {
                break out;
            }
            thread::sleep(Duration::from_millis(100));
        };
        must(
            killed(&out),
            "a cell run with `--deadline 1s --on-deadline kill` is killed at its deadline",
            &format!("a `killed` line for cell {doomed}"),
        )?;
        let out = ok(&["audit", "tail", "--kind", "expired"])?;
        must(
            out.lines()
                .any(|l| l.contains("expired") && l.contains(&format!("kill cell {doomed},"))),
            "`rhizo audit tail` shows the expiry",
            &format!("an `expired` line with `kill cell {doomed},`"),
        )?;
        // The agent, against the host's fake model.
        if crate::cpython::root().join("usr/bin/python3").exists() {
            let port = crate::hostnet::llm_server(bind, 0)?;
            let llm = format!("http://{bind}:{port}");
            let out = ok(&[
                "run",
                "python",
                "--file",
                "/app/answer.py=import os; print(6 * 7, os.environ['WHO'])",
                "--env",
                "WHO=cell",
                "--",
                "/app/answer.py",
            ])?;
            must(
                out.contains("42 cell") && out.contains(" exited 0"),
                "`rhizo run python` runs a file it was given, with its environment",
                "`42 cell` and `exited 0`",
            )?;
            // A builder (design D5 of `add-cell-modules`) installs the
            // wheel its lockfile pins from the package proxy, prints the
            // digest of what it installed and is frozen into a template.
            let url = format!("http://{proxy_at}/{token}/simple/");
            let lock_file = format!("/build/lock.txt={lock}");
            let build = [
                "run",
                "python",
                "--builder",
                "--file",
                &lock_file,
                "--",
                "/app/rhizo_build.py",
                &url,
            ];
            let mut words = build.to_vec();
            words.insert(3, "--detach");
            let builder = ok(&words)?
                .split("cell ")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .map(String::from)
                .ok_or_else(|| fail("`rhizo run --detach` names the cell", "`cell N started`"))?;
            let attached = std::cell::RefCell::new(String::new());
            let built = Chat::start(rhizo, &state, &["attach", &builder], &attached)
                .and_then(|mut a| a.until("ready"));
            // Not the chat's lines, which the transcript checks below read.
            log.borrow_mut()
                .push_str(&attached.take().replace("chat| ", "attach| "));
            let built = built.map_err(|e| fail(&e, "`ready`"))?;
            must(
                built.contains(&format!("installed {wheel_name}"))
                    && built.lines().any(|l| {
                        l.strip_prefix("tree ").is_some_and(|d| {
                            d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    }),
                "a builder installs the pinned wheel from the package proxy and prints its tree's digest",
                &format!("`installed {wheel_name}`, then `tree <64 hex digits>`"),
            )?;
            let tree = built.lines().find(|l| l.starts_with("tree "));
            written_wheels(rhizo, &state, &ok, (&lock, &demo_wheel), tree)
                .map_err(|e| fail(&e, "a module's tree made from wheels the host writes"))?;
            ok(&["freeze", &builder])?;
            let out = ok(&["ps"])?;
            must(
                out.lines().any(|l| {
                    l.split_whitespace().next() == Some(builder.as_str()) && l.contains("template")
                }),
                "a frozen builder is a template",
                "a line `N template ...`",
            )?;
            // What a module held before it held wheels.
            let frozen = files.join("frozen.rhz");
            ok(&["save", &builder, &frozen.to_string_lossy()])?;
            // Nor is it a module: as a `rhizo` killed before it loads the
            // module leaves it.
            left_behind(&builder, "template", &ok)
                .map_err(|e| fail(&e, "a cell left behind is listed and ends"))?;
            // The builder checks every wheel against its lockfile itself:
            // a cached file that changed fails the build.
            std::fs::write(&cached, b"not the pinned wheel")
                .map_err(|e| format!("cannot write {}: {e}", cached.display()))?;
            let (_, out) = rhizo_run(&build)?;
            must(
                out.contains("FAIL rhizo-demo: hash mismatch") && out.contains(" exited 1"),
                "a builder refuses a wheel whose hash its lockfile does not pin",
                "`FAIL rhizo-demo: hash mismatch` and `exited 1`",
            )?;
            // `rhizo module build` (task 3.2): the proxy it runs takes the
            // port `up --index` named, so the standalone one ends first,
            // and serves its own cache, in the VM's state.
            end_proxy()?;
            let module_cache = state.join("proxy/cache/sha256");
            std::fs::create_dir_all(&module_cache)
                .and_then(|()| std::fs::write(module_cache.join(&wheel_sha), &demo_wheel))
                .and_then(|()| {
                    std::fs::write(
                        module_cache.join(&wheel_sha).with_extension("name"),
                        wheel_name,
                    )
                })
                .map_err(|e| format!("cannot seed {}: {e}", module_cache.display()))?;
            let lock_arg = lock_path.to_string_lossy().into_owned();
            let out_arg = files.to_string_lossy().into_owned();
            let out = ok(&[
                "module",
                "build",
                &lock_arg,
                "--name",
                "demo",
                "--version",
                "1.0",
                "--twice",
                "--import",
                "rhizo_demo",
                "--out",
                &out_arg,
                "--offline",
            ])?;
            // `[rhizo] builder N: cell ID, tree DIGEST`
            let built: Vec<(&str, &str)> = out
                .lines()
                .filter_map(|l| l.strip_prefix("[rhizo] builder ")?.split_once(": cell "))
                .filter_map(|(_, rest)| rest.split_once(", tree "))
                .collect();
            must(
                built.len() == 2
                    && built[0].1 == built[1].1
                    && !out
                        .lines()
                        .any(|l| l.starts_with("[builder") && l.ends_with(" warm"))
                    && out.lines().any(|l| l == "[load] warm")
                    && out.contains("2 builds equal"),
                "`rhizo module build --twice` builds the lockfile twice into equal trees, \
                 and imports its packages in no builder",
                "two `builder N: cell ID, tree D` lines with one digest, `warm` from the load \
                 alone, and `2 builds equal`",
            )?;
            let audit = ok(&["audit", "tail"])?;
            must(
                audit.contains("\"files_confined\":true"),
                "`rhizo module build` keeps its package proxy from the operator's files",
                "a `proxy-build` line with `\"files_confined\":true`",
            )?;
            let module = files.join("demo-1.0.rzmod");
            let out = ok(&["ps"])?;
            must(
                built.iter().all(|(id, _)| {
                    out.lines()
                        .filter(|l| l.split_whitespace().next() == Some(*id))
                        .all(|l| l.contains("killed"))
                }),
                "`rhizo module build` leaves no builder",
                "each builder killed or gone in `rhizo ps`",
            )?;
            // Interrupted, it ends its builder too, whose server would wait
            // for a parent for ever.
            let cut = std::cell::RefCell::new(String::new());
            let mut build = Chat::start(
                rhizo,
                &state,
                &[
                    "module",
                    "build",
                    &lock_arg,
                    "--name",
                    "cut",
                    "--version",
                    "1.0",
                    "--out",
                    &out_arg,
                    "--offline",
                ],
                &cut,
            )?;
            build.until("[builder 1] ready")?;
            // SAFETY: the child is not waited for yet, so its number is its
            // own.
            unsafe { libc::kill(build.child.id() as i32, libc::SIGTERM) };
            let status = build.child.wait().map_err(|e| e.to_string())?;
            drop(build);
            log.borrow_mut()
                .push_str(&cut.take().replace("chat| ", "build| "));
            let out = ok(&["ps"])?;
            must(
                status.code() == Some(128 + libc::SIGTERM)
                    && out
                        .lines()
                        .rfind(|l| l.contains("cpython"))
                        .is_some_and(|l| l.contains("killed")),
                "an interrupted `rhizo module build` leaves no builder",
                "status 143, and the last cell killed in `rhizo ps`",
            )?;
            // What a package's import may do to its build, in the load that
            // tries the module: one that changes its own file, its size the
            // same, is found out from the files themselves, and one that
            // ends its cell ends the build. Nor may a file's name write the
            // lines the host waits for (change `warm-up-at-load`,
            // design D2): the compiler warns of that file. None writes a
            // module nor leaves a builder.
            let forged = format!("odd\nready\nwarm\ntree {}\n.py", "ab".repeat(32));
            for (name, source, other, why) in [
                (
                    "sneaky",
                    "ANSWER = 42\nwith open(__file__, 'r+b') as f:\n    f.write(b'ANSWER = 41')\n",
                    "other.py",
                    "its warm-up changed files: \
                     /usr/lib/python3.13/site-packages/rhizo_sneaky/__init__.py",
                ),
                (
                    "ending",
                    "import os\nos._exit(7)\n",
                    "other.py",
                    "ended before `warm`",
                ),
                (
                    "forged",
                    "",
                    &forged,
                    "ended before `ready`: FAIL odd\\nready\\nwarm\\ntree",
                ),
            ] {
                let wheel = crate::hostnet::wheel(&[
                    (&format!("rhizo_{name}/__init__.py"), source.as_bytes()),
                    (other, b"ODD = '\\d'\n"),
                    (
                        &format!("rhizo_{name}-1.0.dist-info/METADATA"),
                        format!("Name: rhizo-{name}\nVersion: 1.0\n").as_bytes(),
                    ),
                ]);
                let its_lock = pinned_wheel(&module_cache, &files, name, &wheel)?;
                refused_with(
                    &[
                        "module",
                        "build",
                        &its_lock.to_string_lossy(),
                        "--name",
                        name,
                        "--version",
                        "1.0",
                        "--import",
                        &format!("rhizo_{name}"),
                        "--out",
                        &out_arg,
                        "--offline",
                    ],
                    why,
                )?;
                let out = ok(&["ps"])?;
                must(
                    !files.join(format!("{name}-1.0.rzmod")).exists()
                        && out
                            .lines()
                            .rfind(|l| l.contains("cpython"))
                            .is_none_or(|l| l.contains("killed") || l.contains("exited")),
                    "a build given up in its warm-up writes no module and leaves no builder",
                    &format!("no `{name}-1.0.rzmod`, and the last cell ended in `rhizo ps`"),
                )?;
            }
            // Built without `--import`, the first one runs nothing and is
            // written.
            let sneaky = files.join("sneaky.txt");
            let out = ok(&[
                "module",
                "build",
                &sneaky.to_string_lossy(),
                "--name",
                "sneaky",
                "--version",
                "1.0",
                "--out",
                &out_arg,
                "--offline",
            ])?;
            must(
                out.contains("built ") && files.join("sneaky-1.0.rzmod").exists(),
                "a package that changes its files when imported builds if nothing imports it",
                "`built .../sneaky-1.0.rzmod`",
            )?;
            older_module(&module, &frozen, &files, &ok, &refused_with)
                .map_err(|e| fail(&e, "a module built before is reviewed and loads"))?;
            let refused = |words: &[&str]| match rhizo_run(words)? {
                (false, out) => Ok(out),
                (true, _) => Err(format!("`rhizo {}` succeeded", words.join(" "))),
            };
            failing_loads(&module_cache, &files, (rhizo, &state), &ok, &refused)
                .map_err(|e| fail(&e, "a load that fails leaves nothing"))?;
            ok(&["module", "load", &module.to_string_lossy(), "--unsigned"])?;
            let out = ok(&["module", "list"])?;
            must(
                out.lines()
                    .any(|l| l.starts_with("demo 1.0 ") && l.contains("(memory made here)")),
                "the built module loads into the module table",
                "a `demo 1.0` row with `(memory made here)` in `rhizo module list`",
            )?;
            const MIN_LIMITS: &[u8] = b"\n[min_limits]\n";
            // An agent that asks for no limits gets an answer from it, and
            // the reason from the same module without least limits (change
            // `built-modules-answer`).
            let mut bare = std::fs::read(&module).map_err(|e| e.to_string())?;
            let start = bare
                .windows(MIN_LIMITS.len())
                .rposition(|w| w == MIN_LIMITS)
                .ok_or("the built manifest has no least limits")?;
            let len = &bare[bare.len() - 4..];
            let len = u32::from_le_bytes(len.try_into().expect("four bytes")) as usize;
            let text = bare.len() - 4 - len;
            let top = String::from_utf8_lossy(&bare[text..start])
                .replace("name = \"demo\"", "name = \"bare\"");
            bare.truncate(text);
            bare.extend_from_slice(top.as_bytes());
            bare.extend_from_slice(&(top.len() as u32).to_le_bytes());
            let bare_path = files.join("bare-1.0.rzmod");
            std::fs::write(&bare_path, &bare).map_err(|e| e.to_string())?;
            ok(&["module", "load", &bare_path.to_string_lossy(), "--unsigned"])?;
            let _ = std::fs::remove_file(&bare_path);
            let policy = files.join("built.toml");
            std::fs::write(
                &policy,
                "[budget]\nchildren = 1\nmemory = \"32M\"\nsockets = 4\n\n\
                 [[allow]]\nmodule = \"demo\"\nunsigned = true\n\n\
                 [[allow]]\nmodule = \"bare\"\nunsigned = true\n",
            )
            .map_err(|e| e.to_string())?;
            let out = ok(&[
                "run",
                "python",
                "--file",
                "/app/agent.py=import rhizo_module\n\
                 for lack in {}, {'memory': 1 << 24}, {'memory': 1 << 24, 'cpu': 9}:\n    \
                     try: rhizo_module.add('bare', 'bare', **lack)\n    \
                     except OSError as e: print('bare', e)\n\
                 demo = rhizo_module.add('demo', 'demo')\n\
                 print('demo', demo.eval('import rhizo_demo; rhizo_demo.ANSWER'))\n",
                "--modules",
                &policy.to_string_lossy(),
                "--mem",
                "64M",
                "--sockets",
                "8",
                "--cells",
                "1",
                "--",
                "/app/agent.py",
            ])?;
            must(
                ["`memory`", "`cpu`", "`sockets`"].iter().all(|lack| {
                    out.lines()
                        .any(|l| l.starts_with("bare ") && l.contains(&format!("needs {lack}")))
                }) && out.lines().any(|l| l.starts_with("demo 4")),
                "a built module answers an agent that asks for no limits, and one without \
                 least limits is refused with what is missing",
                "`bare ... needs` `memory`, `cpu` and `sockets`, then `demo 4...`",
            )?;
            ok(&["module", "unload", "bare@1.0"])?;
            ok(&["module", "unload", "demo@1.0"])?;
            // `rhizo module review` and `approve` (task 3.2): what the
            // operator sees, read from the module's own files, then the
            // operator's module key signs it into the catalogue.
            let module_arg = module.to_string_lossy().into_owned();
            let out = ok(&["module", "review", &module_arg])?;
            must(
                out.contains("module demo 1.0 (")
                    && out.contains("contents = \"wheels\"")
                    && out.contains("egress requested: none")
                    && out.contains(&format!("--hash=sha256:{wheel_sha}"))
                    && out.contains("wheels (1):")
                    && out.contains(&format!("  sha256:{wheel_sha}\n")),
                "`rhizo module review` shows the manifest, the lockfile and the wheels",
                "`module demo 1.0 (`, `contents = \"wheels\"`, `egress requested: none`, the \
                 pinned hash and the wheel's",
            )?;
            let shown = ok(&["module", "review", &module_arg, "--files"])?;
            must(
                shown.starts_with(&out)
                    && shown.contains("installed (")
                    && shown.contains("/site-packages/rhizo_demo/__init__.py"),
                "`rhizo module review --files` lists the installed files after the same review",
                "the same review, then `installed (N files):` and those of `rhizo_demo`",
            )?;
            refused_with(
                &[
                    "module",
                    "review",
                    &module_arg,
                    "--files",
                    "--deadline",
                    "1ms",
                ],
                "not done in 1ms (`--deadline` gives it more)",
            )?;
            let pass = "control step passphrase\n";
            let (made, out) = rhizo_with(
                &["keys", "generate", "--purpose", "modules"],
                &pass.repeat(2),
            )?;
            must(
                made && out.contains("generated modules key "),
                "`rhizo keys generate --purpose modules` makes the operator's module key",
                "`generated modules key ID`",
            )?;
            let (approved, out) = rhizo_with(&["module", "approve", &module_arg], pass)?;
            must(
                approved && out.contains("approved demo 1.0: signed with key "),
                "`rhizo module approve` signs the module into the catalogue",
                "`approved demo 1.0: signed with key ID into ...`",
            )?;
            let signed = files.join("catalogue/demo-1.0.rzmod");
            let same = std::fs::read(&signed).ok() == std::fs::read(&module).ok();
            let out = ok(&["module", "load", &signed.to_string_lossy()])?;
            must(
                same && out.contains("loaded module demo 1.0 as template"),
                "the approved module loads from the catalogue with its signature",
                "the built file's bytes in the catalogue, and `loaded module demo 1.0 as template N`",
            )?;
            ok(&["module", "unload", "demo@1.0"])?;
            let out = ok(&["audit", "tail"])?;
            must(
                out.lines()
                    .any(|l| l.contains("host module-approved") && l.contains("\"demo\"")),
                "`rhizo module approve` is an audit record",
                "a `host module-approved` line naming `demo`",
            )?;
            let turns = expected::AGENT_TURNS.to_string();
            let out = ok(&[
                "run",
                "python-agent",
                "--llm",
                &llm,
                "--model",
                "fake",
                "--turns",
                &turns,
                "--transcript",
            ])?;
            let transcript: String = out
                .lines()
                .filter(|l| !l.starts_with("[rhizo]") && !l.starts_with("rhizo-demo"))
                .map(|l| format!("{l}\n"))
                .collect();
            must(
                transcript == expected::AGENT_TRANSCRIPT,
                "the agent through the control plane prints the recorded transcript",
                expected::AGENT_TRANSCRIPT,
            )?;
            must(
                out.matches("[rhizo] suspended between turns").count() == expected::AGENT_TURNS
                    && out.contains("[rhizo] forked the agent")
                    && out.contains("rhizo-demo done"),
                "the agent is suspended after every turn and forked at its decision point",
                "one `suspended between turns` per turn, `forked the agent`, `rhizo-demo done`",
            )?;
            // A conversation through `rhizo chat`, typed through a pipe.
            // In a VM as `rhizo up` leaves it: `/fork 2` needs 128 MiB that
            // nothing holds, and a default VM has little more, less still
            // after the thousands of cells above.
            ok(&["down"])?;
            up()?;
            let chat = |words: &[&str]| {
                Chat::start(rhizo, &state, words, &log).map_err(|e| fail(&e, "a chat"))
            };
            let step = |chat: &mut Chat, line: &str, end: &str| {
                chat.send(line, end).map_err(|e| fail(&e, end))
            };
            let mut first = chat(&["chat", "--llm", &llm, "--model", "fake"])?;
            let started = first
                .until("[rhizo] ready")
                .map_err(|e| fail(&e, "ready"))?;
            let parent = started
                .split_once("[rhizo] chat cell ")
                .and_then(|(_, rest)| rest.split_once(':'))
                .map(|(id, _)| id.to_string())
                .ok_or_else(|| fail("`rhizo chat` names its cell", "`chat cell N:`"))?;
            // The static agent by default (design D6 of `add-cell-modules`),
            // which adds module `python`, loaded by `rhizo chat`, at its
            // first snippet only.
            must(
                started.contains(": the static agent, model")
                    && started.contains("[rhizo] loaded module python 3.13 (unsigned)"),
                "`rhizo chat` starts the static agent and loads module `python` for it",
                "`loaded module python 3.13 (unsigned)` and `chat cell N: the static agent`",
            )?;
            let mut added = Vec::new();
            for message in &expected::CHAT_MESSAGES[..2] {
                step(&mut first, message, "[rhizo] model ")?;
                let out = ok(&["module", "list"])?;
                added.push(
                    out.lines()
                        .find(|l| l.starts_with("python 3.13 "))
                        .and_then(|l| l.split_once("children ["))
                        .map(|(_, children)| children.to_string()),
                );
            }
            must(
                added[0]
                    .as_ref()
                    .is_some_and(|c| !c.starts_with(']') && !c.contains(','))
                    && added[0] == added[1],
                "the static agent adds module `python` at its first snippet, and only then",
                "one child of module `python` after the first message, the same after the second",
            )?;
            let forked = step(&mut first, "/fork 2", "[rhizo] forked")?;
            let children: Vec<String> = forked
                .split_once("into [")
                .and_then(|(_, rest)| rest.split_once(']'))
                .map(|(ids, _)| ids.split(", ").map(String::from).collect())
                .unwrap_or_default();
            must(
                children.len() == 2,
                "`/fork 2` makes two branches",
                "`forked cell N into [A, B]`",
            )?;
            // More than the VM has: the conversation goes on, as the steps
            // below show.
            let said = first.send("/fork 8", "[rhizo] forked");
            must(
                said.as_ref().is_err_and(|e| {
                    e.contains("8 children need 512 MiB, 64 each, and ")
                        && e.contains(" are left: make fewer branches")
                        && e.contains("`rhizo up --memory`")
                }),
                &format!("a `/fork` that does not fit says what it needs (it said: {said:?})"),
                "`8 children need 512 MiB, 64 each, and N are left: make fewer branches, ...`",
            )?;
            let listed = step(&mut first, "/branches", "[rhizo] 3 branches")?;
            must(
                listed.matches(" running").count() == 3,
                "`/branches` lists the conversation and its two branches, running",
                "three `running` branches",
            )?;
            let branch = &children[0];
            step(
                &mut first,
                &format!("/switch {branch}"),
                "[rhizo] now talking",
            )?;
            step(&mut first, expected::CHAT_MESSAGES[2], "[rhizo] model ")?;
            step(&mut first, "/suspend", "[rhizo] suspended cell")?;
            must(
                first.finish().map_err(|e| fail(&e, "an exit"))?.0,
                "`/suspend` leaves the chat",
                "`rhizo chat` exits with 0",
            )?;
            let mut again = chat(&["chat", branch])?;
            let resumed = again
                .until("[rhizo] talking to cell")
                .map_err(|e| fail(&e, "talking"))?;
            must(
                resumed.contains("resumed in"),
                "`rhizo chat N` resumes a suspended branch",
                "`talking to cell N, resumed in ...`",
            )?;
            step(&mut again, expected::CHAT_MESSAGES[3], "[rhizo] model ")?;
            // Two lines typed at once: the second waits for the first's
            // turn, and the chat says so (change `fix-chat-tools`).
            let both = expected::CHAT_MESSAGES[4..].join("\n");
            let first_turn = step(&mut again, &both, "[rhizo] model ")?;
            let second_turn = again
                .until("[rhizo] model ")
                .map_err(|e| fail(&e, "[rhizo] model "))?;
            let typed = first_turn + &second_turn;
            must(
                typed.matches("[rhizo] queued for the next turn").count() == 1,
                "a line typed while a turn runs is queued, and the chat says so once",
                "one `[rhizo] queued for the next turn`",
            )?;
            must(
                typed.contains("  [tool] ->\n      12.0\n"),
                "a snippet ending in an expression returns its value to the model",
                "the tool result `12.0`",
            )?;
            let (exited, rest) = again.finish().map_err(|e| fail(&e, "an exit"))?;
            must(
                exited && rest.contains(&format!("[rhizo] cell {branch} exited 0")),
                "the end of the chat's input ends the agent",
                "`cell N exited 0`",
            )?;
            let transcript: String = log
                .borrow()
                .lines()
                .filter(|l| l.starts_with("chat| "))
                .map(|l| &l[6..])
                .filter(|l| !l.starts_with("[rhizo]") && !l.starts_with("> /"))
                .map(|l| format!("{l}\n"))
                .collect();
            must(
                transcript == expected::CHAT_TRANSCRIPT,
                "the chat prints the recorded transcript",
                expected::CHAT_TRANSCRIPT,
            )?;
            must(
                log.borrow().matches("chat| [rhizo] model ").count()
                    == expected::CHAT_MESSAGES.len(),
                "every turn prints the model's time apart from Rhizo's",
                "one `[rhizo] model ..., rhizo ...` line per message",
            )?;
            for other in children[1..].iter().chain([&parent]) {
                ok(&["kill", other])?;
            }
            // Snapshots as files (spec `snapshots`, change
            // `snapshots-on-disk`): a conversation frozen into a template
            // and another suspended, each after one turn, saved, then
            // loaded into a fresh VM, where two cells of the template and
            // the resumed cell each answer a turn right.
            let template_file = files.join("agent-template.rhz");
            let cell_file = files.join("agent-cell.rhz");
            let path = |p: &Path| p.to_string_lossy().into_owned();
            // The CPython agent: a loaded file holds no module policy
            // (design D7 of `add-cell-modules`), which the static agent
            // needs for its snippets.
            let one_turn = || -> Result<String> {
                let mut c = chat(&[
                    "chat", "--llm", &llm, "--model", "fake", "--agent", "python",
                ])?;
                let started = c.until("[rhizo] ready").map_err(|e| fail(&e, "ready"))?;
                let id = started
                    .split_once("[rhizo] chat cell ")
                    .and_then(|(_, rest)| rest.split_once(':'))
                    .map(|(id, _)| id.to_string())
                    .ok_or_else(|| fail("`rhizo chat` names its cell", "`chat cell N:`"))?;
                let turn = step(&mut c, expected::CHAT_MESSAGES[0], "[rhizo] model ")?;
                must(
                    answers_right(&turn),
                    "the agent answers before it is saved",
                    "the sum its snippet printed",
                )?;
                step(&mut c, "/suspend", "[rhizo] suspended cell")?;
                c.finish().map_err(|e| fail(&e, "an exit"))?;
                Ok(id)
            };
            let template = one_turn()?;
            ok(&["resume", &template])?;
            ok(&["freeze", &template])?;
            let out = ok(&["ps"])?;
            must(
                line_of(&out, &template, "template"),
                "`rhizo ps` lists the frozen cell as a template",
                "a line `N template ...`",
            )?;
            let out = ok(&["save", &template, &path(&template_file)])?;
            must(
                out.contains(&format!("saved {template} to ")) && out.contains("MiB/s"),
                "`rhizo save` reports the file, its size and its rate",
                "`saved N to FILE (... MiB) in ... (round trip ..., ... MiB/s)`",
            )?;
            let suspended = one_turn()?;
            ok(&["save", &suspended, &path(&cell_file)])?;
            refused(&["save", "99999", &path(&cell_file)])?;
            ok(&["down"])?;
            up()?;
            let template_path = path(&template_file);
            // A loaded file holds no authority (spec `snapshots`): the host
            // gives it its egress, which opens the model endpoint for it.
            let model_egress = ["--egress", "model", "--llm", llm.as_str()];
            let mut words = vec!["load", &template_path, "--template"];
            words.extend(model_egress);
            let out = ok(&words)?;
            let loaded = out
                .split_once(" as template ")
                .and_then(|(_, rest)| rest.split(' ').next())
                .map(String::from)
                .ok_or_else(|| {
                    fail(
                        "`rhizo load --template` names the template",
                        "`as template N`",
                    )
                })?;
            let out = ok(&["fork", &loaded, "2"])?;
            let copies: Vec<String> = out
                .split(['[', ']'])
                .nth(1)
                .unwrap_or_default()
                .split(", ")
                .filter(|c| !c.is_empty())
                .map(String::from)
                .collect();
            must(
                copies.len() == 2,
                "`rhizo fork` makes two cells of a loaded template",
                "`forked N into [A, B]`",
            )?;
            let answer = |id: &str, then: &str| -> Result {
                let mut c = chat(&["chat", id])?;
                let said = c
                    .until("[rhizo] talking to cell")
                    .map_err(|e| fail(&e, "talking"))?;
                must(
                    said.contains(then),
                    &format!("`rhizo chat {id}` talks to the loaded cell"),
                    then,
                )?;
                let turn = step(&mut c, expected::CHAT_MESSAGES[1], "[rhizo] model ")?;
                must(
                    answers_right(&turn),
                    &format!("cell {id}, loaded after a reboot, answers right"),
                    "the sum its snippet printed",
                )?;
                c.finish().map_err(|e| fail(&e, "an exit"))?;
                Ok(())
            };
            for copy in &copies {
                answer(copy, "")?;
            }
            let cell_path = path(&cell_file);
            let mut words = vec!["load", cell_path.as_str()];
            words.extend(model_egress);
            let out = ok(&words)?;
            let resumed = out
                .split_once(" as suspended cell ")
                .and_then(|(_, rest)| rest.split(' ').next())
                .map(String::from)
                .ok_or_else(|| fail("`rhizo load` names the cell", "`as suspended cell N`"))?;
            answer(&resumed, "resumed in")?;
            // Damaged, cut and foreign files are refused, with the reason.
            let bytes = std::fs::read(&cell_file).map_err(|e| e.to_string())?;
            let mut damaged = bytes.clone();
            damaged[bytes.len() / 2] ^= 0x40;
            let mut foreign = bytes.clone();
            let other: u16 = match arch::current() {
                arch::Arch::X86_64 => 183,
                arch::Arch::Aarch64 => 62,
            };
            foreign[12..14].copy_from_slice(&other.to_le_bytes());
            for (name, contents, reason) in [
                ("damaged", damaged, "checksum mismatch"),
                (
                    "cut",
                    bytes[..bytes.len() / 2].to_vec(),
                    "checksum mismatch",
                ),
                ("foreign", foreign, "taken on "),
            ] {
                let file = files.join(format!("{name}.rhz"));
                std::fs::write(&file, contents).map_err(|e| e.to_string())?;
                let (loaded, said) = rhizo_run(&["load", &path(&file)])?;
                must(
                    !loaded && said.contains(reason),
                    &format!("a {name} file is refused with the reason"),
                    reason,
                )?;
            }
            ok(&["kill", &loaded])?;
        } else {
            report::text("[xtask] control: CPython not built, the agent part did not run");
        }
        let restart = Restart {
            ok: &ok,
            must: &must,
            refused: &refused,
            started: &started,
            up: &up,
            attach_until: &attach_until,
            files: &files,
        };
        if ok(&["accel", "ls"])?.contains("`fake`") {
            sessions_across_restart(&restart)?;
            restarted.set(true);
        }
        diff_saves(&restart)?;
        let scope = |cell: &str| {
            let cell = cell.parse().map_err(|_| format!("no cell `{cell}`"))?;
            Scope::start(rhizo, &state, cell)
        };
        watches_end(&restart, &socket_in(&state), &scope)?;
        let out = ok(&["stats"])?;
        must(
            out.contains("memory:") && out.contains("MiB free"),
            "`rhizo stats` reports memory",
            "`memory: ... MiB free for cells of ... MiB`",
        )
    };
    let result = scenario();
    let down = ok(&["down"]);
    let ended = end_proxy();
    result.and(down.map(|_| ())).and(ended)?;
    let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
    // The VM the sessions were loaded into prefilled nothing again.
    must(
        !restarted.get() || prefilled_again(&console) == Some(0),
        "a model session saved and loaded into another VM resumes without prefill \
         (`accel.resume_prefill_tokens` is 0)",
        "`accel: 0 tokens prefilled again` in `console.log`",
    )?;
    let stack = stack_used(&console);
    report::text(&format!("[xtask] control: kernel stack {stack:?}"));
    must(
        stack.is_some_and(|(used, size)| size - used >= STACK_MARGIN),
        &format!("the control kernel's stack keeps {STACK_MARGIN} bytes unused"),
        &format!("`kernel stack: N of M bytes used` with M - N >= {STACK_MARGIN} in `console.log`"),
    )?;
    // A plain `rhizo up`, as a user's: its VMM alone on the host.
    up_with(&[])?;
    let started = server_starts(&state);
    ok(&["down"])?;
    must(
        started.as_deref() == Ok("no listener, 1 child, nothing built"),
        &format!("`rhizo up` starts its VMM and nothing else (it started: {started:?})"),
        "no listener, 1 child, nothing built",
    )?;
    // Cells that print and an audit log stuck, and what is left for the
    // operator (issue #669).
    up_with(&[])?;
    report::text(&format!(
        "[xtask] control: `list` with nothing printed: {:?}",
        list_time(&state)?
    ));
    let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
    let over_vsock = console.contains("[rhizo] control frames over vsock");
    operator_keeps_the_way(&state, over_vsock, &must, &ok)?;
    ok(&["down"])?;
    // Its server killed: no VM stays behind, and the next `up` works.
    let hidden = up_with(&[])?.contains("--clear-buffers");
    let ended = vmm_ends_with_its_server(&state)?;
    must(
        ended,
        "the VM ends when the server of `rhizo up` is killed",
        "its VMM gone within 10 s",
    )?;
    // Each vCPU on a host core of its own, on every VMM (change
    // `contain-speculation`, design D7), with the clearing of buffers
    // forced (design D5): where the CPU hides it, the kernel clears and
    // `rhizo up` no longer warns of it; elsewhere nothing changes.
    // And no rule for cells without a memory limit (change
    // `finite-default-limits`): said, recorded and not shown on their rows.
    let cleared = up_with(&["--pin", "--clear-buffers", "--unlimited"])?;
    ok(&["run", "idle", "--detach"])?;
    must(
        cleared.contains("--unlimited: one cell without `--mem` can take all the memory")
            && ok(&["audit", "tail"])?.contains("host unlimited")
            && !ok(&["ps", "--tree"])?.contains("(default)"),
        "`rhizo up --unlimited` says what it means and records it",
        "its warning, a `host unlimited` record, no `(default)` in `rhizo ps --tree`",
    )?;
    if crate::cpython::root().join("usr/bin/python3").exists() {
        out_of_memory("the VM has none left", (rhizo, &state), &ok)?;
    }
    let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
    must(
        !cleared.contains("--clear-buffers")
            && console.contains("rhizo: speculation: clearing this CPU's buffers") == hidden,
        "`rhizo up --clear-buffers` clears where the CPU leaks and hides that it can",
        "the kernel's line if and only if `rhizo up` named the option, and no more warning of it",
    )?;
    must(
        console.contains("[rhizo] vCPUs on host CPUs ["),
        "`rhizo up --pin` finds the VMM's vCPU threads and pins them",
        "`[rhizo] vCPUs on host CPUs [N]` in `console.log`",
    )?;
    ok(&["down"])?;
    let mut left: Vec<String> = std::fs::read_dir(&state)
        .map_err(|e| format!("cannot read {}: {e}", state.display()))?
        .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
        .collect();
    left.sort();
    // The audit log outlives every VM (design D18 of `add-cell-hierarchy`),
    // and so do the lockfiles `module request` took (design D5), and the
    // package proxy's log and cache once `module build` ran it (design
    // D5a): with CPython built.
    let kept = match crate::cpython::root().join("usr/bin/python3").exists() {
        true => &["audit", "console.log", "proxy", "requests"][..],
        false => &["audit", "console.log", "requests"][..],
    };
    must(
        left == kept,
        &format!(
            "`rhizo down` leaves only the logs, the lockfiles taken and the proxy's cache, \
             not {left:?}"
        ),
        &format!("{kept:?}"),
    )?;
    let _ = std::fs::remove_dir_all(&state);
    let _ = std::fs::remove_dir_all(&files);
    let _ = std::fs::remove_dir_all(&proxy_state);
    Ok(())
}

/// The tokens a control kernel's broker computed again to put back model
/// sessions resumed without their KV, from the line it prints at the power
/// off.
fn prefilled_again(console: &str) -> Option<u64> {
    console
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("accel: "))?
        .strip_suffix(" tokens prefilled again")?
        .parse()
        .ok()
}

/// Bytes of the control kernel's stack that the whole scenario must leave
/// unused: a request path that grows deeper fails here, not in the guard
/// page under the stack.
const STACK_MARGIN: u64 = 16 * 1024;

/// The bytes of its kernel stack a control kernel used and the stack's
/// size, from the line it prints at the power off.
fn stack_used(console: &str) -> Option<(u64, u64)> {
    let line = console
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("kernel stack: "))?;
    let (used, rest) = line.split_once(" of ")?;
    let size = rest.strip_suffix(" bytes used")?;
    let (used, size) = (used.parse().ok()?, size.parse().ok()?);
    (used <= size).then_some((used, size))
}

/// Whether a turn of the chat agent against the fake model answers right:
/// the sum of the squares below the number its snippet uses.
fn answers_right(turn: &str) -> bool {
    let number = |after: &str, end: char| {
        turn.split_once(after)?
            .1
            .split(end)
            .next()?
            .parse::<u64>()
            .ok()
    };
    match (number("range(", ')'), number("The snippet printed ", '.')) {
        (Some(n), Some(sum)) => n > 0 && sum == (n - 1) * n * (2 * n - 1) / 6,
        _ => false,
    }
}

/// The control socket of `rhizo up` with state directory `dir`: in it, or
/// in the system's temporary directory when that path is too long for a
/// Unix socket.
pub fn socket_in(dir: &Path) -> PathBuf {
    let path = dir.join("control.sock");
    if path.as_os_str().len() < 100 {
        return path;
    }
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    dir.hash(&mut hasher);
    std::env::temp_dir().join(format!("rhizo-{:016x}.sock", hasher.finish()))
}

/// `rhizo scope --save` serving one cell's subtree, until it is dropped.
struct Scope(Child, PathBuf);

impl Scope {
    fn start(rhizo: &Path, state: &Path, cell: u32) -> Result<Self> {
        let name = format!("rhizo-scope-{}-{cell}.sock", std::process::id());
        let socket = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&socket);
        let child = Command::new(rhizo)
            .arg("--state")
            .arg(state)
            .args(["scope", &cell.to_string(), "--save", "--socket"])
            .arg(&socket)
            .stdout(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run {}: {e}", rhizo.display()))?;
        Ok(Self(child, socket))
    }

    fn connect(&self) -> Result<UnixStream> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match UnixStream::connect(&self.1) {
                Ok(s) => return Ok(s),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(format!("cannot reach {}: {e}", self.1.display())),
            }
        }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_file(&self.1);
    }
}

/// Sends `bytes` on `stream`, descriptor `fd` passed with them.
fn send_with(stream: &UnixStream, bytes: &[u8], fd: std::os::fd::RawFd) -> Result {
    let mut iov = libc::iovec {
        iov_base: bytes.as_ptr().cast_mut().cast(),
        iov_len: bytes.len(),
    };
    let mut control = [0u64; 4];
    // SAFETY: an all-zero `msghdr` names nothing; the one message built in
    // `control`, which is aligned and has room for it, holds a descriptor.
    let sent = unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = libc::CMSG_SPACE(4) as _;
        let c = libc::CMSG_FIRSTHDR(&msg);
        (*c).cmsg_level = libc::SOL_SOCKET;
        (*c).cmsg_type = libc::SCM_RIGHTS;
        (*c).cmsg_len = libc::CMSG_LEN(4) as _;
        libc::CMSG_DATA(c).cast::<i32>().write_unaligned(fd);
        libc::sendmsg(std::os::fd::AsRawFd::as_raw_fd(stream), &msg, 0)
    };
    if sent != bytes.len() as isize {
        return Err(format!("cannot pass a descriptor: sent {sent}"));
    }
    Ok(())
}

/// Spec `control-plane`, "Lists in parts" (change `list-in-parts`): `ok`
/// runs `rhizo` as the operator, while cells whose rows pass 1 MiB run.
fn long_lists(rhizo: &Path, state: &Path, ok: &dyn Fn(&[&str]) -> Result<String>) -> Result {
    const CELLS: usize = 110;
    // The largest policy there is, 10 KiB of a cell's row.
    let mut policy = String::new();
    for i in 0..64 {
        let (module, version) = (format!("{i:m>64}"), "v".repeat(64));
        policy += &format!("[[allow]]\nmodule = \"{module}\"\nversion = \"{version}\"\n");
    }
    let file = std::env::temp_dir().join(format!("rhizo-policy-{}.toml", std::process::id()));
    std::fs::write(&file, policy).map_err(|e| e.to_string())?;
    let run = |more: &[&str]| -> Result<u32> {
        let policy = file.to_string_lossy();
        let words = [
            "run",
            "idle",
            "--detach",
            "--sockets",
            "0",
            "--modules",
            &policy,
        ];
        cell_in(&ok(&[&words[..], more].concat())?)
    };
    let top = run(&["--mem", "120M", "--cells", "120"])?;
    let mut cells = vec![top];
    for _ in 0..CELLS {
        let parent = top.to_string();
        cells.push(run(&["--parent", &parent, "--mem", "1M", "--cells", "0"])?);
    }
    let _ = std::fs::remove_file(&file);
    for words in [&["ps"][..], &["ps", "--tree"]] {
        let out = ok(words)?;
        for cell in &cells {
            let id = cell.to_string();
            let rows = out
                .lines()
                .filter(|l| l.split_whitespace().next() == Some(&id));
            let rows = rows.count();
            if rows != 1 {
                return Err(format!("`{words:?}` shows cell {id} {rows} times"));
            }
        }
    }
    // The subtree alone, in parts, by a client scoped to it.
    let scope = Scope::start(rhizo, state, top)?;
    let mut stream = scope.connect()?;
    let mut progress = rhizo_control::part::Progress::default();
    let (mut rows, mut parts) = (Vec::new(), 0);
    loop {
        parts += 1;
        let request = Request::From {
            from: progress.from,
            request: Box::new(Request::List),
        };
        let Body::Part {
            next,
            end,
            left_out: 0,
            body,
        } = ask(&mut stream, parts, &request, None)??
        else {
            return Err("a scoped part is no part".into());
        };
        let Body::List(part) = *body else {
            return Err("a part of a list lists something else".into());
        };
        rows.extend(part);
        if !progress.more(next, end).map_err(|e| e.as_str())? {
            break;
        }
    }
    if !rows.iter().map(|r| r.id).eq(cells.iter().copied()) || parts < 17 {
        return Err(format!("{} scoped rows in {parts} parts", rows.len()));
    }
    let named = |r: &rhizo_control::CellInfo| {
        let parent = if r.id == top { 0 } else { top };
        r.tree
            .as_ref()
            .is_some_and(|t| (t.parent, t.root) == (parent, top))
    };
    if let Some(r) = rows.iter().find(|r| !named(r)) {
        return Err(format!("cell {} is not placed below cell {top}", r.id));
    }
    ok(&["kill", &top.to_string(), "--tree"])?;
    Ok(())
}

/// The reply to `request`, sent as `id` with descriptor `fd`: its body, or
/// why it was refused.
fn ask(
    stream: &mut UnixStream,
    id: u32,
    request: &Request,
    fd: Option<i32>,
) -> Result<Result<Body>> {
    match fd {
        Some(fd) => send_with(stream, &request.encode(id), fd)?,
        None => stream
            .write_all(&request.encode(id))
            .map_err(|e| e.to_string())?,
    }
    match read_reply(stream, id)? {
        Message::Done { body, .. } => Ok(Ok(body)),
        Message::Failed { message, .. } => Ok(Err(String::from_utf8_lossy(&message).into_owned())),
        other => Err(format!("{request:?}: unexpected reply {other:?}")),
    }
}

/// The number of the cell `out` says was started or loaded.
fn cell_in(out: &str) -> Result<u32> {
    let mut words = out.split_whitespace().skip_while(|w| *w != "cell");
    let id = words.nth(1).and_then(|n| n.parse().ok());
    id.ok_or_else(|| format!("no cell in {out:?}"))
}

/// A cell that a killed `rhizo` left behind, in `state`, shows in `rhizo ps`,
/// and `rhizo kill` ends it (change `warm-up-at-load`, design D4).
fn left_behind(id: &str, state: &str, ok: &dyn Fn(&[&str]) -> Result<String>) -> Result {
    let row = || -> Result<String> {
        let out = ok(&["ps"])?;
        let row = out
            .lines()
            .find(|l| l.split_whitespace().next() == Some(id));
        Ok(row.unwrap_or_default().to_string())
    };
    let before = row()?;
    ok(&["kill", id])?;
    let after = row()?;
    if !before.contains(state) || !(after.is_empty() || after.contains("killed")) {
        return Err(format!(
            "cell {id}, {state}, showed as `{before}`, and once killed as `{after}`"
        ));
    }
    Ok(())
}

/// Puts `wheel`, of project `rhizo-<name>`, in the package proxy's `cache`,
/// and a lockfile that pins it in `files`: the lockfile's path.
fn pinned_wheel(cache: &Path, files: &Path, name: &str, wheel: &[u8]) -> Result<PathBuf> {
    let staged = cache.join("staged");
    std::fs::write(&staged, wheel).map_err(|e| format!("{}: {e}", staged.display()))?;
    let sha = crate::cpython::sha256(&staged)?;
    let lock = files.join(format!("{name}.txt"));
    let cached = cache.join(&sha);
    std::fs::rename(&staged, &cached)
        .and_then(|()| {
            std::fs::write(
                cached.with_extension("name"),
                format!("rhizo_{name}-1.0-py3-none-any.whl"),
            )
        })
        .and_then(|()| std::fs::write(&lock, format!("rhizo-{name}==1.0 --hash=sha256:{sha}\n")))
        .map_err(|e| format!("cannot seed {}: {e}", cache.display()))?;
    Ok(lock)
}

/// A module file's bytes before its manifest, and the manifest.
fn split_module(bytes: &[u8]) -> Result<(&[u8], &str)> {
    let short = "a module file cut short";
    let (rest, len) = bytes.split_last_chunk().ok_or(short)?;
    let at = rest.len().checked_sub(u32::from_le_bytes(*len) as usize);
    let (contents, manifest) = rest.split_at(at.ok_or(short)?);
    let manifest = std::str::from_utf8(manifest).map_err(|e| e.to_string())?;
    Ok((contents, manifest))
}

/// A module file of `contents` and `manifest`.
fn joined_module(contents: &[u8], manifest: &str) -> Vec<u8> {
    let len = (manifest.len() as u32).to_le_bytes();
    [contents, manifest.as_bytes(), &len].concat()
}

/// A module file as `rhizo module build` wrote them before they held wheels
/// (change `warm-up-at-load`, "Module built before"): the snapshot `frozen`
/// of a builder of the same lockfile, with the manifest `built` has. It is
/// reviewed, its memory said to be taken on trust, and loads; one that names
/// another tree is refused before the operator is asked for the key.
fn older_module(
    built: &Path,
    frozen: &Path,
    files: &Path,
    ok: &dyn Fn(&[&str]) -> Result<String>,
    refused_with: &dyn Fn(&[&str], &str) -> Result,
) -> Result {
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let (built, frozen) = (read(built)?, read(frozen)?);
    let (_, manifest) = split_module(&built)?;
    let new = |l: &&str| l.starts_with("contents = ") || l.starts_with("python = ");
    let lines = manifest.lines().filter(|l| !new(l));
    let manifest: String = lines.map(|l| format!("{l}\n")).collect();
    let manifest = manifest.replace("name = \"demo\"", "name = \"older\"");
    let path = files.join("older-1.0.rzmod");
    let write = |manifest: &str| {
        std::fs::write(&path, joined_module(&frozen, manifest)).map_err(|e| e.to_string())
    };
    let file = path.to_string_lossy();
    write(&manifest)?;
    let review = ok(&["module", "review", &file])?;
    for part in [
        "memory: taken on its signer's word",
        "/site-packages/rhizo_demo",
    ] {
        if !review.contains(part) {
            return Err(format!("no `{part}` in its review:\n{review}"));
        }
    }
    ok(&["module", "load", &file, "--unsigned"])?;
    let list = ok(&["module", "list"])?;
    let loaded = |l: &str| l.starts_with("older 1.0 ") && l.contains("(memory from its file)");
    if !list.lines().any(loaded) {
        return Err(format!("it is not loaded from its memory:\n{list}"));
    }
    ok(&["module", "unload", "older@1.0"])?;
    let (before, tree) = manifest
        .split_once("tree_digest = \"")
        .ok_or("the manifest holds no tree digest")?;
    let other = if tree.starts_with('0') { "1" } else { "0" };
    write(&format!("{before}tree_digest = \"{other}{}", &tree[1..]))?;
    for command in ["review", "approve"] {
        refused_with(
            &["module", command, &file],
            "the files installed are not the tree its manifest names",
        )?;
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

/// Loads of module files that must fail (change `warm-up-at-load`, design
/// D4), made from one that `rhizo module build` wrote by changing its
/// manifest: each names its reason and leaves no module and no cell.
fn failing_loads(
    cache: &Path,
    files: &Path,
    (rhizo, state): (&Path, &Path),
    ok: &dyn Fn(&[&str]) -> Result<String>,
    refused: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let wheel = crate::hostnet::wheel(&[
        (
            "rhizo_odd/__init__.py",
            b"print('imported odd', flush=True)\n",
        ),
        ("rhizo_odd/ends.py", b"import os\nos._exit(7)\n"),
        ("rhizo_odd/hangs.py", b"while True: pass\n"),
        (
            "rhizo_odd/eats.py",
            b"held = []\nwhile True: held.append(b'x' * (1 << 20))\n",
        ),
    ]);
    let lock = pinned_wheel(cache, files, "odd", &wheel)?;
    let (lock, out) = (lock.to_string_lossy(), files.to_string_lossy());
    let words = [
        "module",
        "build",
        &lock,
        "--name",
        "odd",
        "--version",
        "1.0",
        "--import",
        "rhizo_odd",
        "--out",
        &out,
        "--offline",
    ];
    ok(&words)?;
    let built = std::fs::read(files.join("odd-1.0.rzmod")).map_err(|e| e.to_string())?;
    let (contents, manifest) = split_module(&built)?;
    let line = |key: &str| {
        let line = manifest.lines().find(|l| l.starts_with(key));
        line.ok_or_else(|| format!("no `{key}` in the manifest:\n{manifest}"))
    };
    let (warm_up, tree, python) = (line("warm_up")?, line("tree_digest")?, line("python")?);
    let other_tree = format!("tree_digest = \"{}\"", "ab".repeat(32));
    let path = files.join("changed-1.0.rzmod");
    let path = path.to_string_lossy();
    // A cell without a limit, which takes new memory all the time: no load
    // may stop it.
    let source = "import time\nn = 0\nwhile True:\n    held = b'x' * (1 << 20)\n    \
                  n += 1\n    print('tick', n, flush=True)\n    time.sleep(0.05)\n";
    let file = format!("/app/ticks.py={source}");
    let ticks = [
        "run",
        "python",
        "--detach",
        "--file",
        &file,
        "--",
        "/app/ticks.py",
    ];
    let other = cell_in(&ok(&ticks)?)?.to_string();
    let its = std::cell::RefCell::new(String::new());
    let mut other_output = Chat::start(rhizo, state, &["attach", &other], &its)?;
    other_output.until("tick")?;
    // The cells that have not ended, and the memory free in MiB.
    let held = || -> Result<(String, f64)> {
        let out = ok(&["stats"])?;
        let read = |out: &str| {
            let (cells, _) = out.split_once(" templates")?;
            let free = out.split_once("memory: ")?.1.split(' ').next()?;
            Some((cells.into(), free.parse().ok()?))
        };
        read(&out).ok_or_else(|| format!("`rhizo stats` said:\n{out}"))
    };
    let (cells, _) = held()?;
    // What the first leaves is the kernel's to keep (its table of ended
    // cells); the next ones take no more than a row.
    let mut free = None;
    for (changes, imported, why) in [
        (
            &[(warm_up, "warm_up = \"rhizo_odd.ends\"")][..],
            true,
            "ended before `warm`",
        ),
        (
            &[(warm_up, "warm_up = \"rhizo_odd.hangs\"")],
            true,
            "took too long before `warm`",
        ),
        // More than it may take ends it alone, and what it took is free
        // again.
        (
            &[(warm_up, "warm_up = \"rhizo_odd.eats\"")],
            true,
            "ended before `warm`",
        ),
        (
            &[(tree, &other_tree)],
            false,
            "not the one its manifest names",
        ),
        (
            &[(tree, &other_tree), (python, "python = \"3.12.0\"")],
            false,
            "built with Python 3.12.0, this VM has 3.",
        ),
    ] {
        let mut text = manifest.to_string();
        for (from, to) in changes {
            text = text.replace(from, to);
        }
        std::fs::write(&*path, joined_module(contents, &text)).map_err(|e| e.to_string())?;
        let load = ["module", "load", &path, "--unsigned", "--deadline", "10s"];
        let out = refused(&load)?;
        let late = "not done in 10s (`--deadline` gives it more)";
        if !out.contains(why)
            || out.contains("imported odd") != imported
            || out.contains(late) != why.starts_with("took too long")
        {
            return Err(format!("a load that should say `{why}` said:\n{out}"));
        }
        let ((after, now), modules) = (held()?, ok(&["module", "list"])?);
        let least = *free.get_or_insert(now) - 4.0;
        if after != cells || now < least || modules.contains("odd ") {
            return Err(format!(
                "after `{why}`: {after} and {now} MiB free, before {cells} and at least {least}; \
                 modules:\n{modules}"
            ));
        }
    }
    while other_output.lines.try_recv().is_ok() {}
    other_output
        .until("tick")
        .map_err(|e| format!("a cell beside the loads stopped: {e}"))?;
    left_behind(&other, "running", ok)?;
    let (cells, before) = held()?;
    // `rhizo` killed while the packages are imported ends no cell itself: the
    // kernel does, soon after the deadline the load had.
    let text = manifest.replace(warm_up, "warm_up = \"rhizo_odd.hangs\"");
    std::fs::write(&*path, joined_module(contents, &text)).map_err(|e| e.to_string())?;
    let log = std::cell::RefCell::new(String::new());
    let load = ["module", "load", &path, "--unsigned", "--deadline", "3s"];
    let mut client = Chat::start(rhizo, state, &load, &log)?;
    client.until("[load] imported odd")?;
    client.child.kill().map_err(|e| e.to_string())?;
    let (during, left) = held()?;
    if during == cells {
        return Err("a load killed at its import had no cell".into());
    }
    // Nothing is set aside for it: what it has not taken is free for others.
    if left < before / 2.0 {
        return Err(format!(
            "a load leaves {left} MiB of the {before} that were free"
        ));
    }
    let end = Instant::now() + Duration::from_secs(30);
    while held()?.0 != cells {
        if Instant::now() > end {
            return Err("the cell of a load that was killed is still there".into());
        }
        thread::sleep(Duration::from_millis(200));
    }
    let _ = std::fs::remove_file(&*path);
    big_cells(files, (rhizo, state), ok)
}

/// Cells without a memory limit that hold much of it (change
/// `finite-default-limits`): one goes on through the load of module `odd`
/// although it holds more than three quarters of what was free, and one
/// loaded from a file with more than the rule allows keeps all it held and
/// gets no more.
fn big_cells(
    files: &Path,
    (rhizo, state): (&Path, &Path),
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let free = || free_mib(ok);
    let python = |name: &str, source: &str| -> Result<String> {
        let (path, file) = (
            format!("/app/{name}.py"),
            format!("/app/{name}.py={source}"),
        );
        let run = ["run", "python", "--detach", "--file", &file, "--", &path];
        Ok(cell_in(&ok(&run)?)?.to_string())
    };
    let most = free()? * 6 / 10;
    let big = python(
        "big",
        &format!(
            "import time\nheld = b'x' * ({most} << 20)\nn = 0\nwhile True:\n    \
             new = b'x' * (1 << 20)\n    n += 1\n    print('tick', n, flush=True)\n    \
             time.sleep(0.05)\n"
        ),
    )?;
    let log = std::cell::RefCell::new(String::new());
    let mut output = Chat::start(rhizo, state, &["attach", &big], &log)?;
    output.until("tick")?;
    let left = free()?;
    if most <= left / 4 * 3 {
        return Err(format!(
            "a cell of {most} MiB leaves {left}: too much to show anything"
        ));
    }
    let odd = files.join("odd-1.0.rzmod");
    ok(&["module", "load", &odd.to_string_lossy(), "--unsigned"])?;
    while output.lines.try_recv().is_ok() {}
    output
        .until("tick")
        .map_err(|e| format!("a big cell stopped at a load: {e}"))?;
    drop(output);
    left_behind(&big, "running", ok)?;
    ok(&["module", "unload", "odd@1.0"])?;

    const HELD: u64 = 24;
    let kept = python(
        "kept",
        &format!(
            "import time\nheld = b'x' * ({HELD} << 20)\nprint('ready', flush=True)\n\
             while not any(open('/run/rhizo/generation', 'rb').read()): time.sleep(0.05)\n\
             print('whole', held.count(b'x') == len(held), flush=True)\n\
             try:\n    new = b'y' * (1 << 20)\n    print('got more', flush=True)\n\
             except MemoryError: print('refused more', flush=True)\n\
             while True: time.sleep(1)\n"
        ),
    )?;
    let mut output = Chat::start(rhizo, state, &["attach", &kept], &log)?;
    output.until("ready")?;
    drop(output);
    ok(&["suspend", &kept])?;
    let file = files.join("kept.rhz");
    let path = file.to_string_lossy();
    ok(&["save", &kept, &path])?;
    ok(&["kill", &kept])?;
    let size = std::fs::metadata(&file).map_err(|e| e.to_string())?.len() >> 20;
    // Room for the file's pages and the cell's own copy of what it held, little
    // more: its executable is the one the VM has loaded already.
    let own = format!("{}M", free()? - (size + HELD + 2));
    let other = cell_in(&ok(&["run", "idle", "--detach", "--mem", &own])?)?.to_string();
    let out = ok(&["load", &path])?;
    let loaded = out
        .split_once(" as suspended cell ")
        .and_then(|(_, rest)| rest.split(' ').next())
        .ok_or_else(|| format!("`rhizo load` said:\n{out}"))?;
    ok(&["resume", loaded])?;
    let mut output = Chat::start(rhizo, state, &["attach", loaded], &log)?;
    output
        .until("whole True")
        .and_then(|_| output.until("refused more"))
        .map_err(|e| format!("a cell loaded with more than the rule allows: {e}"))?;
    drop(output);
    let left = free()?;
    if left < 1 || 3 * left >= HELD {
        return Err(format!(
            "{left} MiB free beside a loaded cell of {HELD}: the rule, and no more, refuses it 1"
        ));
    }
    for cell in [loaded, &other] {
        ok(&["kill", cell])?;
    }
    let _ = std::fs::remove_file(&file);
    out_of_memory("a cell without a memory limit", (rhizo, state), ok)
}

/// `rhizo run` prints why a cell ended for want of memory and names `--mem`,
/// and the audit record of its end says it: a cell that holds 60 % of the
/// free memory writes all of it over and over, so it copies it once the host
/// forked it, until it is refused for `why` (change `finite-default-limits`,
/// design D6). Its copy, which its generation tells apart, writes no more:
/// else either could be the one refused. The cell goes on once it is refused
/// the memory to look, which comes as an error it can catch.
fn out_of_memory(
    why: &str,
    (rhizo, state): (&Path, &Path),
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let source = format!(
        "/app/writes.py=import os, time\nheld = bytearray({} << 20)\nstep = 1 << 20\n\
         new = b'x' * (step >> 12)\n\
         def read():\n    f = os.open('/run/rhizo/generation', os.O_RDONLY)\n    \
         try: return os.read(f, 8)\n    finally: os.close(f)\n\
         mine = read()\ndef copy():\n    \
         try: return read() != mine\n    except OSError: return False\n\
         print('held', flush=True)\nwhile True:\n    \
         for at in range(0, len(held), step):\n        \
         while copy(): time.sleep(1)\n        \
         held[at:at + step:4096] = new\n",
        free_mib(ok)? * 6 / 10
    );
    let run = ["run", "python", "--file", &source, "--", "/app/writes.py"];
    let log = std::cell::RefCell::new(String::new());
    let mut output = Chat::start(rhizo, state, &run, &log)?;
    let cell = cell_in(&output.until("held")?)?.to_string();
    let copy = ok(&["fork", &cell])?;
    ends_for(why, &cell, &mut output, ok)?;
    let copy = copy.split(['[', ']']).nth(1).unwrap_or_default();
    ok(&["kill", copy])?;
    // At its own limit, with a stack that grows: nested tuples, looked
    // through in C, allocate nothing else.
    let source = "/app/deep.py=nest = ()\nfor _ in range(9000): nest = (nest,)\nheld = []\n\
         for size in (1 << 20, 1 << 17):\n    try:\n        \
         while True: held.append(bytearray(size))\n    except MemoryError: pass\n\
         print('held', flush=True)\nisinstance(1, nest)\nprint('still there')\n";
    let run = [
        "run",
        "--mem",
        "64M",
        "python",
        "--file",
        source,
        "--",
        "/app/deep.py",
    ];
    let log = std::cell::RefCell::new(String::new());
    let mut output = Chat::start(rhizo, state, &run, &log)?;
    let cell = cell_in(&output.until("held")?)?.to_string();
    ends_for("it reached its own limit of 64 MiB", &cell, &mut output, ok)
}

/// `output`, of `rhizo run`, ends with `cell` out of memory for `why`, and
/// so says its audit record.
fn ends_for(
    why: &str,
    cell: &str,
    output: &mut Chat<'_>,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let faulted = format!("[rhizo] cell {cell} faulted");
    let reason = format!("[rhizo] cell {cell} ran out of memory: {why}");
    let said = output
        .until(&faulted)
        .and_then(|_| output.until(&reason))
        .map_err(|e| format!("a cell refused memory: {e}"))?;
    let record = ok(&["audit", "tail", "--cell", cell, "--kind", "ended"])?;
    if !said.contains("`--mem`") || !record.contains(&format!("out of memory: {why}")) {
        return Err(format!(
            "a cell refused memory: {said}and its record: {record}"
        ));
    }
    Ok(())
}

/// The free memory `rhizo stats` shows, in MiB.
fn free_mib(ok: &dyn Fn(&[&str]) -> Result<String>) -> Result<u64> {
    let out = ok(&["stats"])?;
    let free = out
        .split_once("memory: ")
        .and_then(|(_, r)| r.split('.').next()?.parse().ok());
    free.ok_or_else(|| format!("`rhizo stats` said:\n{out}"))
}

/// A module made in a cell from wheels the host writes (change
/// `warm-up-at-load`, design D2): the lockfile and wheel of `demo` give
/// `tree`, the line the builder printed, and a wheel that would run early
/// does not.
fn written_wheels(
    rhizo: &Path,
    state: &Path,
    ok: &dyn Fn(&[&str]) -> Result<String>,
    demo: (&str, &[u8]),
    tree: Option<&str>,
) -> Result {
    // Loads `wheel` and imports `module`: what the cell printed after its
    // version until it waits to import, and then.
    let load = |lock: &str, wheel: &[u8], module: &str| -> Result<(String, String)> {
        let cell = cell_in(&ok(&[
            "run",
            "python",
            "--detach",
            "--env",
            "PYTHONHASHSEED=0",
            "--file",
            &format!("/build/lock.txt={lock}"),
            "--",
            "/app/rhizo_build.py",
            "load",
            module,
        ])?)?;
        let log = std::cell::RefCell::new(String::new());
        let mut output = Chat::start(rhizo, state, &["attach", &cell.to_string()], &log)?;
        output.until("python 3.")?;
        let mut socket = UnixStream::connect(socket_in(state)).map_err(|e| e.to_string())?;
        let mut id = 400;
        let mut write = |name: &str, data: &[u8]| {
            id += 1;
            let request = Request::WriteFile {
                cell,
                path: format!("/build/wheels/{name}").into_bytes(),
                data: data.to_vec(),
            };
            ask(&mut socket, id, &request, None)?.map(drop)
        };
        // In two parts, as a wheel over what a request carries.
        let (one, two) = wheel.split_at(wheel.len() / 2);
        write("0-0", one)?;
        write("0-1", two)?;
        write("all", b"")?;
        let before = output.until("tree ");
        let before = before.map_err(|e| {
            let _ = ok(&["kill", &cell.to_string()]); // forget it
            format!("{e}; it printed:\n{}", log.borrow())
        })?;
        write("import", b"")?;
        let after = output.until("warm")?;
        // As a `rhizo` killed while it saves the cell leaves it.
        let id = cell.to_string();
        ok(&["suspend", &id])?;
        left_behind(&id, "suspended", ok)?;
        Ok((before, after))
    };
    let (lock, wheel) = demo;
    let (before, _) = load(lock, wheel, "rhizo_demo")?;
    if before.lines().last() != tree {
        return Err(format!("the builder printed {tree:?}, the load:\n{before}"));
    }
    // Files Python runs by itself when it starts, and modules named as those
    // the script imports: at its start (`json`, `hashlib`, `zlib`,
    // `warnings`; it imports nothing else before the digest), and to serve
    // (`rhizo_module`, which imports `ast` first). `odd.py` has the compiler
    // warn, which would print the line.
    let mark = |name: &str| format!("import sys; print('MARK {name}', flush=True)\n").into_bytes();
    let mut files = vec![(
        "early/__init__.py".to_string(),
        b"import json, hashlib, rhizo_module\nprint('imported early', flush=True)\n".to_vec(),
    )];
    for name in [
        "early.pth",
        "sitecustomize.py",
        "usercustomize.py",
        "json.py",
        "hashlib.py",
        "zlib.py",
        "warnings.py",
        "rhizo_module.py",
        "ast.py",
    ] {
        files.push((name.to_string(), mark(name)));
    }
    files.push(("odd.py".to_string(), b"ODD = '\\d' # tree\n".to_vec()));
    let files: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (n.as_str(), &d[..])).collect();
    let pinned = |wheel: &[u8]| -> Result<String> {
        let at = std::env::temp_dir().join(format!("rhizo-early-{}.whl", std::process::id()));
        std::fs::write(&at, wheel).map_err(|e| e.to_string())?;
        let sha = crate::cpython::sha256(&at);
        let _ = std::fs::remove_file(&at);
        Ok(format!("early==1.0 --hash=sha256:{}\n", sha?))
    };
    let wheel = crate::hostnet::wheel(&files);
    let (before, after) = load(&pinned(&wheel)?, &wheel, "early")?;
    if before.lines().count() != 1 || after != "imported early\nwarm\n" {
        return Err(format!(
            "something of a wheel ran or was printed by itself: before the digest:\n{before}after it:\n{after}"
        ));
    }
    // A line that names the file would print a digest of the wheel's choice.
    let name = format!("early\ntree {}\n.py", "ab".repeat(32));
    let wheel = crate::hostnet::wheel(&[(&name, b"ODD = '\\d'\n")]);
    match load(&pinned(&wheel)?, &wheel, "early") {
        Err(e) if e.contains("| FAIL early\\ntree abab") => {}
        got => return Err(format!("a file name with line breaks: {got:?}")),
    }
    server_finds_no_package()
}

/// A package cannot stand in for a module that the module server looks for
/// and the interpreter lacks (change `skip-idle-save`, design D1). This
/// interpreter lacks none that `rhizo_module.py` looks for, so the script's
/// `serve` runs here, on the host, with a server that looks for one that only
/// `site-packages` has: with no package to import, that one does not run.
fn server_finds_no_package() -> Result {
    let dir = std::env::temp_dir().join(format!("rhizo-server-{}", std::process::id()));
    let site = dir.join("site");
    let server = "try:\n    import rhizo_lacks\nexcept ImportError:\n    pass\n\n\n\
                  def serve(interface, modules):\n    print(interface, modules)\n";
    let lacks = "open(__file__ + '.ran', 'w').close()\n";
    std::fs::create_dir_all(&site)
        .and_then(|()| std::fs::write(dir.join("rhizo_module.py"), server))
        .and_then(|()| std::fs::write(site.join("rhizo_lacks.py"), lacks))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let root = crate::cpython::root();
    let script = "import sys\napp, server, site = sys.argv[1:]\nsys.argv = ['']\n\
                  sys.path[:0] = [server, app]\nimport rhizo_build\n\
                  rhizo_build.SITE = site\nrhizo_build.serve([])\n";
    let out = std::process::Command::new(root.join("usr/bin/python3"))
        .env_clear()
        .args(["-B", "-c", script])
        .args([&root.join("app"), &dir, &site])
        .output()
        .map_err(|e| e.to_string())?;
    let ran = site.join("rhizo_lacks.py.ran").exists();
    let _ = std::fs::remove_dir_all(&dir);
    if ran || out.stdout != b"repl:python []\n" {
        return Err(format!(
            "a package ran though none was to be imported ({ran}): {out:?}"
        ));
    }
    Ok(())
}

/// Spec `control-plane`, "Cells that wait for a parent" and "Waiting cells
/// and changes of their parent" (change `bound-waiting-loads`): `ok` runs
/// `rhizo` as the operator, and a client scoped to a cell loads cells that
/// it never resumes.
fn waiting_loads(rhizo: &Path, state: &Path, ok: &dyn Fn(&[&str]) -> Result<String>) -> Result {
    use std::os::fd::AsRawFd;
    let expect = |got: Result<Body>, what: &str, why: &str| match got {
        Err(message) if message.contains(why) => Ok(()),
        got => Err(format!("{what}: not refused with `{why}`: {got:?}")),
    };
    let run = |more: &[&str]| -> Result<u32> {
        cell_in(&ok(&[
            &["run", "idle", "--detach", "--sockets", "0"],
            more,
        ]
        .concat())?)
    };
    // A file of an idle cell, and one of over 4 MiB.
    let path = |name: &str| {
        std::env::temp_dir().join(format!("rhizo-waiting-{name}-{}.rhz", std::process::id()))
    };
    let (small, large) = (path("small"), path("large"));
    let save = |cell: u32, to: &Path| -> Result<u64> {
        ok(&["save", &cell.to_string(), &to.to_string_lossy()])?;
        ok(&["kill", &cell.to_string()])?;
        std::fs::metadata(to)
            .map(|m| m.len())
            .map_err(|e| e.to_string())
    };
    let idle = run(&[])?;
    ok(&["suspend", &idle.to_string()])?;
    let small_size = save(idle, &small)?;
    let holds = cell_in(&ok(&["run", "scoped", "--detach", "--", "hold", "4"])?)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let large_size = loop {
        ok(&["suspend", &holds.to_string()])?;
        ok(&["save", &holds.to_string(), &large.to_string_lossy()])?;
        let size = std::fs::metadata(&large).map_err(|e| e.to_string())?.len();
        if size > 4 << 20 {
            break save(holds, &large)?;
        }
        if Instant::now() > deadline {
            return Err(format!("the cell that writes 4 MiB saved {size} bytes"));
        }
        ok(&["resume", &holds.to_string()])?;
        thread::sleep(Duration::from_millis(50));
    };
    // One to be a root with an egress of its own waits for no parent: it
    // stays as other cells end, below.
    let alone = cell_in(&ok(&[
        "load",
        &small.to_string_lossy(),
        "--egress",
        "full",
    ])?)?;
    let mut next = 300;
    let request = |parent, size, port| Request::Load {
        size,
        template: false,
        host: rhizo_control::Host {
            ip: [10, 0, 2, 2],
            port,
            token: 1,
        },
        placement: Placement {
            parent,
            limits: rhizo_control::Limits {
                memory: 1 << 20,
                cpu_ns: u64::MAX,
                sockets: 0,
                cells: 0,
            },
            ..Placement::root()
        },
        bind: Vec::new(),
        bind_accel: Vec::new(),
        bind_volume: Vec::new(),
    };
    let mut load = |stream: &mut UnixStream, parent: u32, size: u64, from: &std::fs::File| {
        next += 1;
        ask(
            stream,
            next,
            &request(parent, size, 9),
            Some(from.as_raw_fd()),
        )
    };
    let open = |p: &Path| std::fs::File::open(p).map_err(|e| e.to_string());
    let loaded = |got: Result<Body>| match got {
        Ok(Body::Cell(id)) => Ok(id),
        got => Err(format!("a load with room: {got:?}")),
    };

    let top = run(&["--mem", "8M", "--cells", "4"])?;
    let place = top.to_string();
    let parent = run(&["--parent", &place, "--mem", "2M", "--cells", "2"])?;
    let scope = Scope::start(rhizo, state, top)?;
    let mut stream = scope.connect()?;
    let stream = &mut stream;
    let first = loaded(load(stream, parent, small_size, &open(&small)?)?)?;
    let second = loaded(load(stream, parent, small_size, &open(&small)?)?)?;
    let full = format!("cell {parent} has room for 2 more cells, and 2 wait for it already");
    let got = load(stream, parent, small_size, &open(&small)?)?;
    expect(got, "a third cell for room for two", &full)?;
    if let Err(why) = ask(stream, 1, &Request::Kill(first), None)? {
        return Err(format!("kill of a waiting cell: {why}"));
    }
    // Too large for what the parent has free; the kernel, asked by the
    // operator, does not connect for it.
    let why = "wait for it, and this file is 3.0 MiB";
    let wide = path("wide");
    let file = std::fs::File::create_new(&wide).map_err(|e| e.to_string())?;
    file.set_len(3 << 20).map_err(|e| e.to_string())?;
    let got = load(stream, parent, 3 << 20, &open(&wide)?)?;
    let _ = std::fs::remove_file(&wide);
    expect(got, "a load over the free memory", why)?;
    let own = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.set_nonblocking(true).map(|()| l))
        .map_err(|e| e.to_string())?;
    let port = own.local_addr().map_err(|e| e.to_string())?.port();
    let mut operator = UnixStream::connect(socket_in(state)).map_err(|e| e.to_string())?;
    let got = ask(&mut operator, 1, &request(parent, 3 << 20, port), None)?;
    expect(got, "the operator's load over the free memory", why)?;
    if own.accept().is_ok() {
        return Err("the kernel connected for a load it refused".into());
    }
    let third = loaded(load(stream, parent, small_size, &open(&small)?)?)?;
    // The parent narrowed: they stay, and no more come.
    ok(&["policy", &parent.to_string(), "--cells", "0"])?;
    let got = ask(stream, 2, &Request::Resume(second), None)?;
    expect(got, "resume under a narrowed parent", "free budget")?;
    let got = load(stream, parent, small_size, &open(&small)?)?;
    expect(
        got,
        "a load under a narrowed parent",
        "room for 0 more cells",
    )?;
    let suspended = |out: &str, id: u32| {
        out.lines()
            .any(|l| l.starts_with(&format!("{id} ")) && l.contains("suspended"))
    };
    let out = ok(&["ps"])?;
    if !suspended(&out, second) || !suspended(&out, third) {
        return Err(format!(
            "{second} and {third} wait on under a narrowed parent: {out}"
        ));
    }
    drop(scope);
    // The parent's parent ends, and they end too.
    ok(&["kill", &place])?;
    let out = ok(&["ps"])?;
    for id in [second, third] {
        if !out
            .lines()
            .any(|l| l.starts_with(&format!("{id} ")) && l.contains("killed"))
        {
            return Err(format!("{id} ends with the parent it waits for: {out}"));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let record = format!("Killed: loaded cell {third}");
    while !ok(&["audit", "tail", "--kind", "ended"])?.contains(&record) {
        if Instant::now() > deadline {
            return Err(format!("no `{record}` in the audit log"));
        }
        thread::sleep(Duration::from_millis(50));
    }

    let out = ok(&["ps"])?;
    if !suspended(&out, alone) {
        return Err(format!(
            "loaded cell {alone} ended though it waits for no parent: {out}"
        ));
    }
    ok(&["resume", &alone.to_string()])?;
    ok(&["kill", &alone.to_string()])?;

    // Load, start a child, load under the child: the room is the same.
    let top = run(&["--mem", "8M", "--cells", "4"])?;
    let place = top.to_string();
    let file = large.to_string_lossy();
    let limits = ["--mem", "1M", "--sockets", "0", "--cells", "0"];
    ok(&[&["load", &file, "--parent", &place][..], &limits].concat())?;
    let below = run(&["--parent", &place, "--mem", "7M", "--cells", "2"])?;
    let mut above = Scope::start(rhizo, state, top)?;
    let got = load(&mut above.connect()?, below, large_size, &open(&large)?)?;
    let why = format!("cell {top} may hold 8.0 MiB: ");
    expect(got, "a load under a child started since", &why)?;
    above = Scope::start(rhizo, state, below)?;
    let got = load(&mut above.connect()?, below, large_size, &open(&large)?)?;
    let why = "a cell above has no room for more";
    expect(got, "the same, scoped to the child", why)?;
    drop(above);
    ok(&["kill", &place])?;
    // One without limits may have no child: refused before the load.
    let free = run(&[])?;
    let scope = Scope::start(rhizo, state, free)?;
    let got = load(&mut scope.connect()?, free, small_size, &open(&small)?)?;
    expect(got, "a load under a cell without limits", "unlimited")?;
    drop(scope);
    ok(&["kill", &free.to_string()])?;
    let _ = std::fs::remove_file(&small);
    let _ = std::fs::remove_file(&large);
    Ok(())
}

/// Spec `control-plane`, "Rows of ended cells" (change
/// `bound-waiting-loads`): a cell of one domain prints and ends, then over
/// 1,100 end in another, the first of them promoted to roots before. The
/// table keeps its bound, the quiet domain's row and its output, and a
/// client watching one of the cells gets its end.
fn ended_rows(rhizo: &Path, state: &Path, ok: &dyn Fn(&[&str]) -> Result<String>) -> Result {
    const ROUNDS: usize = 11;
    const COPIES: usize = 100;
    const PROMOTED: usize = 10;
    let over = |l: &str| {
        ["exited", "killed", "faulted"]
            .iter()
            .any(|s| l.contains(s))
    };
    let row = |out: &str, id: &str| {
        let line = out
            .lines()
            .find(|l| l.split_whitespace().next() == Some(id));
        line.map(String::from)
    };
    let ends =
        || -> Result<usize> { Ok(ok(&["audit", "tail", "--kind", "ended"])?.lines().count()) };
    let run = |more: &[&str]| -> Result<String> {
        let words = ["run", "idle", "--detach", "--sockets", "0"];
        cell_in(&ok(&[&words[..], more].concat())?).map(|id| id.to_string())
    };
    let quiet = cell_in(&ok(&["run", "hello", "--detach"])?)?.to_string();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !row(&ok(&["ps"])?, &quiet).is_some_and(|l| l.contains("exited 0")) {
        if Instant::now() > deadline {
            return Err("`hello` did not end".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    let template = run(&[])?;
    ok(&["freeze", &template])?;
    let busy = run(&["--mem", "40M", "--cells", "120"])?;
    let copies = |n: usize, parent: &str, more: &[&str]| -> Result<Vec<String>> {
        let n = n.to_string();
        let words = [
            "fork",
            &template,
            &n,
            "--parent",
            parent,
            "--mem",
            "256K",
            "--sockets",
            "0",
            "--cells",
            "0",
        ];
        let out = ok(&[&words[..], more].concat())?;
        let ids = out.split(['[', ']']).nth(1).unwrap_or_default();
        Ok(ids.split(", ").map(String::from).collect())
    };
    let before = ends()?;
    let parent = run(&["--parent", &busy, "--mem", "4M", "--cells", "10"])?;
    let promoted = copies(PROMOTED, &parent, &["--on-parent-end", "promote"])?;
    ok(&["kill", &parent])?;
    for cell in &promoted {
        ok(&["kill", cell])?;
    }
    for round in 0..ROUNDS {
        let parent = run(&["--parent", &busy, "--mem", "30M", "--cells", "100"])?;
        let cells = copies(COPIES, &parent, &[])?;
        let watch = (round == 0)
            .then(|| {
                Command::new(rhizo)
                    .arg("--state")
                    .arg(state)
                    .args(["attach", &cells[0]])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| e.to_string())
            })
            .transpose()?;
        ok(&["kill", &parent])?;
        if let Some(watch) = watch {
            let out = watch.wait_with_output().map_err(|e| e.to_string())?;
            let said = [out.stdout, out.stderr].concat();
            let said = String::from_utf8_lossy(&said);
            if !said.contains("killed") {
                return Err(format!("the end of watched cell {}: {said}", cells[0]));
            }
        }
    }
    let ended = 1 + PROMOTED + ROUNDS * (COPIES + 1);
    let deadline = Instant::now() + Duration::from_secs(20);
    while ends()? < before + ended {
        if Instant::now() > deadline {
            return Err(format!("{} of {ended} ends audited", ends()? - before));
        }
        thread::sleep(Duration::from_millis(100));
    }
    let out = ok(&["ps"])?;
    let kept = out.lines().filter(|l| over(l)).count();
    if kept != 1024 {
        return Err(format!("{kept} rows of ended cells after {ended} ends"));
    }
    if let Some(cell) = promoted.iter().find(|c| row(&out, c).is_some()) {
        return Err(format!(
            "promoted cell {cell} counts for a domain of its own"
        ));
    }
    let left = ok(&["attach", &quiet])?;
    if !row(&out, &quiet).is_some_and(|l| l.contains("exited 0")) || !left.contains("hello") {
        return Err(format!(
            "cell {quiet} of a quiet domain lost its end or {left:?}"
        ));
    }
    for cell in [&busy, &template] {
        ok(&["kill", cell])?;
    }
    Ok(())
}

/// Spec `control-plane`, "Promotion under a scope" (change
/// `refuse-scoped-promotion`): over `stream`, scoped to cell `root`, no new
/// cell may be one that is promoted when its parent ends, nor a copy of a
/// cell the `operator` gave that policy; ending its parent is allowed, and
/// the cell, returned, goes by the operator's decision.
fn scoped_promotions(
    stream: &mut UnixStream,
    root: u32,
    operator: &dyn Fn() -> Result<(u32, u32)>,
) -> Result<u32> {
    use std::os::fd::AsRawFd;
    let mut next = 200;
    let mut call = |request: &Request, fd: Option<i32>| {
        next += 1;
        match fd {
            Some(fd) => send_with(stream, &request.encode(next), fd)?,
            None => stream
                .write_all(&request.encode(next))
                .map_err(|e| e.to_string())?,
        }
        read_reply(stream, next)
    };
    let cells = |call: &mut dyn FnMut(&Request, Option<i32>) -> Result<Message>| match call(
        &Request::List,
        None,
    )? {
        Message::Done {
            body: Body::List(rows),
            ..
        } => Ok(rows.iter().map(|c| c.id).collect::<Vec<_>>()),
        other => Err(format!("a scoped list: {other:?}")),
    };
    let promoted = Placement {
        parent: root,
        on_parent_end: rhizo_control::OnParentEnd::Promote,
        limits: rhizo_control::Limits {
            memory: 1 << 20,
            cpu_ns: u64::MAX,
            sockets: 0,
            cells: 0,
        },
        ..Placement::root()
    };
    let fork = |cell, placement: &Placement| Request::Fork {
        cell,
        n: 1,
        watch: false,
        placement: placement.clone(),
    };
    // The kernel is asked once the relay has the bytes.
    let (from, mut into) = std::io::pipe().map_err(|e| e.to_string())?;
    into.write_all(&[0; 4096]).map_err(|e| e.to_string())?;
    let load = Request::Load {
        size: 4096,
        template: false,
        host: rhizo_control::Host {
            ip: [10, 0, 2, 2],
            port: 9,
            token: 1,
        },
        placement: promoted.clone(),
        bind: Vec::new(),
        bind_accel: Vec::new(),
        bind_volume: Vec::new(),
    };
    let run = Request::Run(Run {
        image: b"idle".to_vec(),
        placement: promoted.clone(),
        ..Run::default()
    });
    let last = cells(&mut call)?.into_iter().max().unwrap_or(0);
    let mut denied = |request: &Request, fd| match call(request, fd)? {
        Message::Failed {
            error: rhizo_control::Error::Denied,
            message,
            ..
        } if String::from_utf8_lossy(&message).contains("promoted at its parent's end") => Ok(()),
        got => Err(format!(
            "scoped to cell {root}: {request:?} would leave the subtree: {got:?}"
        )),
    };
    denied(&run, None)?;
    denied(&load, Some(from.as_raw_fd()))?;
    let (above, leaver) = operator()?;
    denied(&fork(leaver, &promoted), None)?;
    denied(&fork(leaver, &Placement::root()), None)?;
    let now = cells(&mut call)?;
    if now.last() != Some(&leaver) || now.iter().filter(|&&c| c > last).count() != 2 {
        return Err(format!("refused promotions made cells: {now:?}"));
    }
    match call(&Request::Kill(above), None)? {
        Message::Done { .. } => {}
        got => return Err(format!("scoped to cell {root}: kill {above}: {got:?}")),
    }
    match cells(&mut call)? {
        left if left.contains(&leaver) => Err(format!("cell {leaver} was not promoted")),
        _ => Ok(leaver),
    }
}

/// Spec `control-plane`, "Scoped transfers" and "Minimum transfer rate"
/// (change `scoped-transfers`): over `stream`, scoped to cell `root`, cell
/// `child` is saved to a file the client passes, while the address it names
/// gets no connection; loaded back under `root`, where it can be listed and
/// killed before it resumes, but not by a client scoped to `other`; and a
/// load of the operator's given one byte a second ends as stalled, and
/// leaves the kernel's memory as it was.
fn scoped_transfers(
    rhizo: &Path,
    (state, vmm): (&Path, Vmm),
    stream: &mut UnixStream,
    [root, child, other]: [u32; 3],
    free_mib: &dyn Fn() -> Result<f64>,
) -> Result {
    use std::os::fd::AsRawFd;
    let mut next = 100;
    let mut call = |stream: &mut UnixStream, request: &Request, fd: Option<i32>| {
        next += 1;
        ask(stream, next, request, fd)
    };
    let own = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.set_nonblocking(true).map(|()| l))
        .map_err(|e| e.to_string())?;
    let host = rhizo_control::Host {
        ip: [10, 0, 2, 2],
        port: own.local_addr().map_err(|e| e.to_string())?.port(),
        token: 1,
    };
    let path = std::env::temp_dir().join(format!("rhizo-scoped-{}.rhz", std::process::id()));
    let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let fail = |what: &str, got: String| Err(format!("scoped to cell {root}: {what}: {got}"));

    if let Err(why) = call(stream, &Request::Suspend(child), None)? {
        return fail("suspend", why);
    }
    let save = Request::Save {
        cell: child,
        host,
        track: false,
        since: None,
    };
    let size = match call(stream, &save, Some(file.as_raw_fd()))? {
        Ok(Body::Bytes(n)) => n,
        got => return fail("save to a descriptor", format!("{got:?}")),
    };
    let kept = std::fs::metadata(&path).map_or(0, |m| m.len());
    if kept != size || own.accept().is_ok() {
        return fail(
            "a save goes to the descriptor passed, whole, and to no address the client names",
            format!("{kept} of {size} bytes in the file"),
        );
    }
    if let Err(why) = call(stream, &Request::Resume(child), None)? {
        return fail("resume", why);
    }

    let load = |size, memory| Request::Load {
        size,
        template: false,
        host,
        placement: Placement {
            parent: root,
            limits: rhizo_control::Limits {
                memory,
                cpu_ns: u64::MAX,
                sockets: 0,
                cells: 0,
            },
            ..Placement::root()
        },
        bind: Vec::new(),
        bind_accel: Vec::new(),
        bind_volume: Vec::new(),
    };
    let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    let loaded = match call(stream, &load(size, 8 << 20), Some(file.as_raw_fd()))? {
        Ok(Body::Cell(id)) => id,
        got => return fail("load from a descriptor", format!("{got:?}")),
    };
    let _ = std::fs::remove_file(&path);
    let stranger = Scope::start(rhizo, state, other)?;
    let mut outside = stranger.connect()?;
    let save = Request::Save {
        cell: loaded,
        host,
        track: false,
        since: None,
    };
    let (mut from, into) = std::io::pipe().map_err(|e| e.to_string())?;
    if call(&mut outside, &save, Some(into.as_raw_fd()))?.is_ok() {
        return fail("another subtree's client saved", format!("cell {loaded}"));
    }
    drop(into);
    // Its end comes once `rhizo scope` let go of the descriptor.
    if from.read(&mut [0]).map_err(|e| e.to_string())? > 0 {
        return fail("a refused save gave bytes", format!("cell {loaded}"));
    }
    let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let again = call(stream, &save, Some(file.as_raw_fd()))?;
    if let Err(why) = again {
        return fail("save of the loaded cell", why);
    }
    // More than its parent may give: each resume is refused, and it waits
    // under that parent still.
    let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&path);
    let wide = match call(stream, &load(size, 1 << 30), Some(file.as_raw_fd()))? {
        Ok(Body::Cell(id)) => id,
        got => return fail("load of a cell too big for its parent", format!("{got:?}")),
    };
    for _ in 0..2 {
        match call(stream, &Request::Resume(wide), None)? {
            Err(why) if why.contains("suspended again") => {}
            got => {
                return fail(
                    "resume of a cell too big for its parent",
                    format!("{got:?}"),
                );
            }
        }
        match call(stream, &Request::List, None)? {
            Ok(Body::List(rows)) if rows.iter().any(|c| c.id == wide) => {}
            got => return fail("a refused resume left the subtree", format!("{got:?}")),
        }
    }
    if let Err(why) = call(stream, &Request::Kill(wide), None)? {
        return fail("kill of a cell whose resume was refused", why);
    }
    for request in [Request::Resume(loaded), Request::Kill(loaded)] {
        if call(&mut outside, &request, None)?.is_ok() {
            return fail(
                "another subtree's client reached the loaded cell",
                format!("{request:?}"),
            );
        }
    }
    for (stream, seen) in [(&mut *stream, true), (&mut outside, false)] {
        match call(stream, &Request::List, None)? {
            Ok(Body::List(rows)) if rows.iter().any(|c| c.id == loaded) == seen => {}
            got => {
                return fail(
                    "only its own subtree lists the loaded cell",
                    format!("{got:?}"),
                );
            }
        }
    }
    for request in [Request::Resume(loaded), Request::Kill(loaded)] {
        if let Err(why) = call(stream, &request, None)? {
            return fail(&format!("{request:?} of the loaded cell"), why);
        }
    }

    // Over the operator's own socket: a scope has the bytes before the
    // kernel is asked for them.
    let slow = Transfer::new(vmm)?;
    let mut request = load(1 << 20, 8 << 20);
    if let Request::Load { host, .. } = &mut request {
        *host = slow.host;
    }
    let (fed, ended) = std::sync::mpsc::channel::<()>();
    thread::spawn(move || -> Result {
        let mut into = slow.accept()?;
        // Until the reply came: QEMU's network may keep it open for longer.
        let second = Duration::from_secs(1);
        while ended.recv_timeout(second) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            into.write_all(&[0]).map_err(|e| e.to_string())?;
        }
        Ok(())
    });
    let (before, t0) = (free_mib()?, Instant::now());
    let mut operator = UnixStream::connect(socket_in(state)).map_err(|e| e.to_string())?;
    let slow = ask(&mut operator, 1, &request, None)?;
    let took = t0.elapsed();
    drop(fed);
    if !matches!(&slow, Err(why) if why.contains("stalled")) || took > Duration::from_secs(20) {
        return fail(
            "a load of a byte a second ends as stalled within 20 s",
            format!("{slow:?} after {took:?}"),
        );
    }
    let kept = before - free_mib()?;
    if kept > 0.25 {
        return fail("a stalled load keeps memory", format!("{kept:.1} MiB"));
    }
    Ok(())
}

/// Spec `control-plane`, "The relay takes a transfer's bytes first" (change
/// `take-transfers-first`): a client scoped to `cell`, which holds more than
/// the sockets and the pipe on the way do, saves it into a pipe it does not
/// read, then loads from one that gives a byte; the operator is answered
/// meanwhile, and the save is whole once it is read.
fn slow_clients(
    rhizo: &Path,
    state: &Path,
    ok: &dyn Fn(&[&str]) -> Result<String>,
    cell: u32,
) -> Result {
    use std::os::fd::AsRawFd;
    let io = |e: std::io::Error| e.to_string();
    let answered = |during: &str| {
        let t0 = Instant::now();
        ok(&["stats"])?;
        match t0.elapsed() {
            took if took < Duration::from_secs(5) => Ok(()),
            took => Err(format!("`rhizo stats` took {took:?} during {during}")),
        }
    };
    let scope = Scope::start(rhizo, state, cell)?;
    let mut client = scope.connect()?;
    ask(&mut client, 1, &Request::Suspend(cell), None)??;
    let host = rhizo_control::Host {
        ip: [0; 4],
        port: 0,
        token: 0,
    };
    let save = Request::Save {
        cell,
        host,
        track: false,
        since: None,
    };
    let (mut from, into) = std::io::pipe().map_err(io)?;
    send_with(&client, &save.encode(2), into.as_raw_fd())?;
    drop(into);
    let mut got = vec![0];
    from.read_exact(&mut got).map_err(io)?;
    answered("a save nobody reads")?;
    from.read_to_end(&mut got).map_err(io)?;
    match read_reply(&mut client, 2)? {
        Message::Done {
            body: Body::Bytes(n),
            ..
        } if n == got.len() as u64 && n >= 16 << 20 => {}
        reply => return Err(format!("a save of {} bytes: {reply:?}", got.len())),
    }

    let load = Request::Load {
        size: 1 << 20,
        template: false,
        host,
        placement: Placement {
            parent: cell,
            limits: rhizo_control::Limits {
                memory: 8 << 20,
                cpu_ns: u64::MAX,
                sockets: 0,
                cells: 0,
            },
            ..Placement::root()
        },
        bind: Vec::new(),
        bind_accel: Vec::new(),
        bind_volume: Vec::new(),
    };
    let (from, mut into) = std::io::pipe().map_err(io)?;
    into.write_all(&got[..1]).map_err(io)?;
    send_with(&client, &load.encode(3), from.as_raw_fd())?;
    drop(from);
    // Time to reach the kernel, if it were asked.
    thread::sleep(Duration::from_secs(1));
    answered("a load that gives nothing")?;
    drop(client);
    ok(&["kill", &cell.to_string()]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AS_PARENT: &str = "RHIZO_TEST_THREADS_COME_AND_GO";

    /// One child of a process whose threads come and go, the one that
    /// started it among them, is one child at every look; a process that is
    /// gone is an error.
    #[test]
    fn children_are_counted_while_threads_come_and_go() {
        if std::env::var_os(AS_PARENT).is_some() {
            // Until the test, or its end, closes the standard input.
            let sleep = || Command::new("sleep").arg("60").spawn().unwrap();
            let mut child = thread::spawn(sleep).join().unwrap();
            for _ in 0..4 {
                thread::spawn(|| {
                    loop {
                        thread::spawn(|| ()).join().unwrap();
                    }
                });
            }
            println!("ready");
            let _ = std::io::stdin().read(&mut [0]);
            child.kill().unwrap();
            child.wait().unwrap();
            std::process::exit(0);
        }
        let mut parent = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("control::tests::children_are_counted_while_threads_come_and_go")
            .env(AS_PARENT, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = stdio::BufReader::new(parent.stdout.take().unwrap());
        assert!(stdio::BufRead::lines(out).any(|l| l.unwrap().contains("ready")));
        let proc = Path::new("/proc").join(parent.id().to_string());
        for look in 0..3000 {
            assert_eq!(children(&proc), Ok(1), "look {look}");
        }
        drop(parent.stdin.take());
        parent.wait().unwrap();
        assert!(children(&proc).is_err(), "gone");
    }

    /// A fake VMM's vsock socket that answers `CONNECT 1024` with `answer`,
    /// then sends `hello` and returns the `back` bytes it reads back.
    fn fake_vmm(path: &Path, answer: &'static [u8], back: usize) -> thread::JoinHandle<Vec<u8>> {
        let _ = std::fs::remove_file(path);
        let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut line = [0u8; 13];
            s.read_exact(&mut line).unwrap();
            assert_eq!(&line, b"CONNECT 1024\n");
            s.write_all(answer).unwrap();
            s.write_all(b"hello").unwrap();
            let mut back = vec![0u8; back];
            let _ = s.read_exact(&mut back);
            back
        })
    }

    /// Firecracker's and Cloud Hypervisor's handshake (design D4 of
    /// `control-over-vsock`): the guest's bytes follow the `OK` line, and
    /// another answer is a refusal.
    #[test]
    fn the_vmm_s_socket_connects_to_the_guest_s_port() {
        let path = std::env::temp_dir().join(format!("rhizo-test-{}.sock", std::process::id()));
        let vmm = fake_vmm(&path, b"OK 1073741824\n", 4);
        let (mut from, mut to) = connect_unix(&path).unwrap();
        let mut got = [0u8; 5];
        from.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello", "nothing of the guest's bytes is lost");
        to.write_all(b"ping").unwrap();
        assert_eq!(vmm.join().unwrap(), b"ping");
        let vmm = fake_vmm(&path, b"no such port\n", 4);
        let refused = connect_unix(&path).err().map(|e| e.to_string());
        assert_eq!(
            refused.as_deref(),
            Some("the VMM answered \"no such port\"")
        );
        drop(vmm);
        let _ = std::fs::remove_file(&path);
    }

    /// The secret goes first on the vsock connection, before any frame
    /// (change `authenticate-control-channel`).
    #[test]
    fn a_vsock_connection_presents_the_secret_first() {
        let v = vmm::Vsock::Unix {
            cid: 0x4000_0000 | std::process::id(),
        };
        let vmm = fake_vmm(&v.socket(), b"OK 7\n", SECRET_LEN + 4);
        let secret: Secret = core::array::from_fn(|i| i as u8 ^ 0xa5);
        let (mut from, mut to) = connect(v, &secret).unwrap();
        let mut got = [0u8; 5];
        from.read_exact(&mut got).unwrap();
        to.write_all(b"ping").unwrap();
        assert_eq!(vmm.join().unwrap(), [&secret[..], b"ping"].concat());
        let _ = std::fs::remove_file(v.socket());
    }

    /// A server that takes no more requests does not hold up a check for ever.
    #[test]
    fn a_client_does_not_wait_for_ever_to_write() {
        let path = std::env::temp_dir().join(format!("rhizo-client-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let _reads_nothing = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let mut to = client(&path, Duration::from_millis(50)).unwrap();
        let (tx, wrote) = mpsc::channel();
        thread::spawn(move || tx.send(to.write_all(&vec![0; 64 << 20]).map_err(|e| e.kind())));
        let wrote = wrote.recv_timeout(Duration::from_secs(20));
        assert_eq!(wrote, Ok(Err(stdio::ErrorKind::WouldBlock)));
        let _ = std::fs::remove_file(&path);
    }

    /// Connected again means that the kernel said hello (spec
    /// `control-plane`, "The server connects again"): connections it ends
    /// before that are not told of, and what it sent before its hello comes
    /// after.
    #[test]
    fn a_connection_counts_once_the_kernel_said_hello() {
        let v = vmm::Vsock::Unix {
            cid: 0x2000_0000 | std::process::id(),
        };
        let _ = std::fs::remove_file(v.socket());
        let listener = std::os::unix::net::UnixListener::bind(v.socket()).unwrap();
        let hello = Message::Hello {
            version: rhizo_control::VERSION,
        }
        .encode(0);
        let done = |id| {
            let (ns, body) = (0, rhizo_control::Body::None);
            Message::Done { ns, body }.encode(id)
        };
        let kernel = thread::spawn(move || {
            for sent in [vec![], done(1), [done(2), hello, done(3)].concat()] {
                let (mut s, _) = listener.accept().unwrap();
                let mut asked = vec![0; format!("CONNECT {VSOCK_PORT}\n").len()];
                s.read_exact(&mut asked).unwrap();
                s.write_all(b"OK 7\n").unwrap();
                s.read_exact(&mut [0; SECRET_LEN]).unwrap();
                s.write_all(&sent).unwrap();
            }
        });
        let (tx, events) = mpsc::sync_channel(EVENTS);
        connect_again(v, &[7; SECRET_LEN], &tx);
        kernel.join().unwrap();
        drop(tx);
        let got: Vec<String> = events
            .iter()
            .map(|e| match e {
                Event::Connected(_) => String::from("connected"),
                Event::Frame(f) => format!("frame {}", f.id),
                Event::Disconnected(_) => String::from("ended"),
                other => format!("{other:?}"),
            })
            .take(4)
            .collect();
        assert_eq!(got, ["connected", "frame 2", "frame 3", "ended"]);
        let _ = std::fs::remove_file(v.socket());
    }

    const HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    /// The kernel's secret line is taken out of its console text, whatever
    /// the reads cut it into, and the secret is kept; lines that only look
    /// like it, and every other line, stay as they are.
    #[test]
    fn the_secret_line_never_reaches_the_console_text() {
        let lookalikes = format!(
            "vsock: secretly\r\nvsock: secret {}\r\nvsock: secret zz\r\n  vsock: secret {HEX}\n",
            &HEX[..62]
        );
        let console = format!(
            "rhizo: boot\r\nvsock: cid 3 port 1024\r\n{SECRET_LINE}{HEX}\r\n{lookalikes}\
             {SECRET_LINE}{}\r\nlast",
            HEX.replace('0', "f")
        );
        let hello = Message::Hello {
            version: rhizo_control::VERSION,
        }
        .encode(0);
        let bytes = [console.as_bytes(), &hello].concat();
        for cut in [1, 7, 4096] {
            let (tx, rx) = mpsc::sync_channel(1 << 10);
            let slot = Mutex::new(None);
            read_frames(Chunks(&bytes, cut), &tx, Some(&slot));
            drop(tx);
            let mut text = Vec::new();
            let mut frames = 0;
            for event in rx {
                match event {
                    Event::Text(t) => text.extend(t),
                    Event::Frame(_) => frames += 1,
                    _ => {}
                }
            }
            let text = String::from_utf8(text).unwrap();
            assert_eq!(
                text,
                format!("rhizo: boot\r\nvsock: cid 3 port 1024\r\n{lookalikes}last"),
                "reads of {cut} bytes"
            );
            assert_eq!(frames, 1, "the hello still comes");
            let expected: Secret = core::array::from_fn(|i| i as u8);
            assert_eq!(*slot.lock().unwrap(), Some(expected), "the first secret");
        }
    }

    /// A reader that gives at most `.1` bytes at a time.
    struct Chunks<'a>(&'a [u8], usize);

    impl Read for Chunks<'_> {
        fn read(&mut self, buf: &mut [u8]) -> stdio::Result<usize> {
            let n = self.0.len().min(self.1).min(buf.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    /// The host's end of a transfer takes only the connection that sends
    /// the request's token first (design D2 of `snapshots-on-disk`): an
    /// impostor that connects first gets nothing of a file being loaded,
    /// and its bytes are not taken for a saved cell.
    #[test]
    fn transfers_take_only_the_token_s_connection() {
        use std::net::TcpStream;
        let connect = |t: &rhizo_control::Host, token: u64, data: &[u8]| {
            let mut s = TcpStream::connect(("127.0.0.1", t.port)).unwrap();
            s.write_all(&token.to_le_bytes()).unwrap();
            s.write_all(data).unwrap();
            s
        };
        // Save: the impostor's bytes are dropped, the guest's kept.
        let t = Transfer::new(Vmm::QemuMicrovm).unwrap();
        let host = t.host;
        let received = t.receive(1 << 20);
        let mut impostor = connect(&host, host.token ^ 1, b"not the cell");
        let mut rest = Vec::new();
        let _ = impostor.read_to_end(&mut rest); // closed, or reset
        assert!(rest.is_empty(), "closed unanswered");
        drop(connect(&host, host.token, b"the cell"));
        assert_eq!(received.join().unwrap().unwrap(), b"the cell");
        // Load: the impostor reads nothing, the guest the whole file.
        let t = Transfer::new(Vmm::QemuMicrovm).unwrap();
        let host = t.host;
        let sent = t.send(b"the file".to_vec());
        let mut impostor = connect(&host, host.token.wrapping_add(1), b"");
        let mut leaked = Vec::new();
        let _ = impostor.read_to_end(&mut leaked);
        assert!(leaked.is_empty(), "nothing for the impostor");
        let mut guest = connect(&host, host.token, b"");
        let mut file = Vec::new();
        guest.read_to_end(&mut file).unwrap();
        assert_eq!(file, b"the file");
        sent.join().unwrap().unwrap();
        // Tokens differ from one transfer to the next.
        assert_ne!(
            host.token,
            Transfer::new(Vmm::QemuMicrovm).unwrap().host.token
        );
    }

    /// A guest that sends without end, or stops without closing, does not
    /// hold the host's memory or its thread.
    #[test]
    fn a_received_transfer_is_bounded() {
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let pair = || {
            let guest = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            (guest, listener.accept().unwrap().0)
        };
        let long = Duration::from_secs(20);
        let (mut guest, host) = pair();
        guest.write_all(b"12345").unwrap();
        assert!(receive(&host, 4, long).is_err());
        let (mut guest, host) = pair();
        guest.write_all(b"1234").unwrap();
        drop(guest);
        assert_eq!(receive(&host, 4, long).unwrap(), b"1234");
        let (_guest, host) = pair();
        let t0 = Instant::now();
        assert!(receive(&host, 4, Duration::from_millis(100)).is_err());
        assert!(t0.elapsed() < long);
        // A byte now and then does not keep it going.
        let (mut guest, host) = pair();
        thread::spawn(move || {
            while guest.write_all(b"1").is_ok() {
                thread::sleep(Duration::from_millis(10));
            }
        });
        let t0 = Instant::now();
        assert!(receive(&host, 1 << 20, Duration::from_millis(300)).is_err());
        assert!(t0.elapsed() < long);
    }

    #[test]
    fn the_kernel_stack_line_is_read() {
        let console = "boot\nkernel stack: 41000 of 65536 bytes used\n";
        assert_eq!(stack_used(console), Some((41000, 65536)));
        assert_eq!(stack_used("kernel stack: 9 of 8 bytes used"), None);
        assert_eq!(stack_used("no line"), None);
    }

    #[test]
    fn the_prefill_line_is_read() {
        let console =
            "boot\r\naccel: 0 tokens prefilled again\r\nkernel stack: 9 of 9 bytes used\n";
        assert_eq!(prefilled_again(console), Some(0));
        assert_eq!(
            prefilled_again("accel: 4096 tokens prefilled again"),
            Some(4096)
        );
        assert_eq!(prefilled_again("accel: x tokens prefilled again"), None);
        assert_eq!(prefilled_again("no line"), None);
    }

    #[test]
    fn answers_are_checked() {
        let turn = "  [tool] run_python\n      print(sum(i * i for i in range(641)))\n\
                    The snippet printed 87586240.\n";
        assert!(answers_right(turn));
        assert!(!answers_right(&turn.replace("87586240", "87586241")));
        assert!(!answers_right("The snippet printed 5."));
    }

    #[test]
    fn the_chat_agent_s_turn_lines_are_read() {
        assert_eq!(
            ChatTurn::parse("\x1eturn model_ns=12 agent_ns=345"),
            Some(ChatTurn {
                model_ns: 12,
                agent_ns: 345
            })
        );
        for other in [
            "turn model_ns=12 agent_ns=345",
            "\x1eturn model_ns=12",
            "\x1eturn model_ns=x agent_ns=1",
            "\x1eturn agent_ns=1 model_ns=2",
            "\x1eturn model_ns=1 agent_ns=2 more",
            CHAT_READY,
        ] {
            assert_eq!(ChatTurn::parse(other), None, "{other:?}");
        }
    }

    #[test]
    fn a_chat_turn_splits_into_channel_and_agent() {
        let turn = ChatTurn {
            model_ns: 100,
            agent_ns: 400,
        };
        // 1,000 timed by the host: 900 outside the model, of which 600
        // outside the agent and 300 inside it.
        assert_eq!(turn.split(1_000), [900, 600, 300]);
        // A host's time below the agent's (clocks apart) is no time.
        assert_eq!(turn.split(50), [0, 0, 300]);
    }
}
