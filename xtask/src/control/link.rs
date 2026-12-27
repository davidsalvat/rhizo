//! The link to a control kernel: its console, its frames and the VM that serves them.

use super::*;
use std::sync::{Condvar, MutexGuard};

/// How long a control kernel may take to boot and say hello.
pub const BOOT_TIMEOUT: Duration = Duration::from_secs(120);

/// How long a booted control kernel's vsock may take to answer.
pub(super) const VSOCK_TIMEOUT: Duration = Duration::from_secs(10);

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
pub(super) const EVENTS: usize = 16;

/// Where frames go: the serial line, or the vsock stream once connected.
pub(super) type Link = Box<dyn Write + Send>;

/// The secret a vsock connection presents first.
pub type Secret = [u8; SECRET_LEN];

/// Takes the kernel's secret line ([`SECRET_LINE`]) out of its console
/// text, so that the secret reaches no console log or error report. A line
/// is held back only while it may still be that line.
#[derive(Debug, Default)]
pub(super) struct SecretFilter {
    /// The current line, while it may be the secret line.
    pub(super) held: Vec<u8>,
    /// Whether the next byte continues a line.
    pub(super) mid_line: bool,
    /// The first secret seen.
    pub(super) secret: Option<Secret>,
}

impl SecretFilter {
    /// Takes a byte of console text; what is text goes to `text`.
    pub(super) fn push(&mut self, byte: u8, text: &mut Vec<u8>) {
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
pub(super) fn may_be_secret_line(line: &[u8]) -> bool {
    let prefix = SECRET_LINE.as_bytes();
    let n = line.len().min(prefix.len());
    line[..n] == prefix[..n]
        && line.len() <= prefix.len() + 2 * SECRET_LEN + 1
        && line[n..]
            .iter()
            .all(|b| b.is_ascii_hexdigit() || *b == b'\r')
}

/// The secret a whole line gives, if it is a secret line.
pub(super) fn secret_of(line: &[u8]) -> Option<Secret> {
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

/// Sends frames to a VM, from any thread, in the order they asked to: a
/// `Mutex` alone lets who just sent go again before those waiting.
#[derive(Clone)]
pub struct Writer(Arc<Shared>);

struct Shared {
    link: Mutex<Link>,
    /// The next number to give, and the number whose turn it is.
    turns: Mutex<(u64, u64)>,
    passed: Condvar,
}

/// A turn to send; the next one's once dropped.
struct Turn<'a>(&'a Shared);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        lock(&self.0.turns).1 += 1;
        self.0.passed.notify_all();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl std::fmt::Debug for Writer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Writer")
    }
}

impl Writer {
    /// One that writes to `link`.
    pub fn new(link: Link) -> Self {
        Self(Arc::new(Shared {
            link: Mutex::new(link),
            turns: Mutex::default(),
            passed: Condvar::new(),
        }))
    }

    /// Waits for those who asked before.
    fn turn(&self) -> Turn<'_> {
        let mut turns = lock(&self.0.turns);
        let mine = turns.0;
        turns.0 += 1;
        let waits = |t: &mut (u64, u64)| t.1 != mine;
        drop(self.0.passed.wait_while(turns, waits));
        Turn(&self.0)
    }

    /// Sends bytes (whole frames) to the kernel.
    pub fn send(&self, bytes: &[u8]) -> Result {
        self.with(|send| send(bytes))
    }

    /// Runs `f`, which may send, while nobody else sends or changes where
    /// it goes.
    pub fn with<T>(&self, f: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result) -> T) -> T {
        let _turn = self.turn();
        let mut link = lock(&self.0.link);
        f(&mut |bytes| {
            link.write_all(bytes)
                .and_then(|()| link.flush())
                .map_err(|e| format!("cannot write to the VM: {e}"))
        })
    }

    /// What is sent from now on goes where `other`, held nowhere else, sent
    /// it.
    pub fn replace(&self, other: Writer) {
        if let Some(other) = Arc::into_inner(other.0) {
            *lock(&self.0.link) = other.link.into_inner().unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Nothing can be sent from now on, until [`replace`](Self::replace).
    pub fn close(&self) {
        // Has room for no byte: every write fails.
        *lock(&self.0.link) = Box::new(<&mut [u8]>::default());
    }
}

/// A running control kernel.
#[derive(Debug)]
pub struct Vm {
    pub(super) child: Child,
    pub(super) stdin: Writer,
    pub(super) events: Receiver<Event>,
    /// Console text seen by [`call`](Self::call), for error reports.
    pub console: Vec<u8>,
    pub(super) next_id: u32,
    /// The VM's socket device, if it has one.
    pub(super) vsock: Option<vmm::Vsock>,
    /// The secret the kernel gave on the serial line.
    pub(super) secret: Arc<Mutex<Option<Secret>>>,
    /// Where events go, until the vsock reader takes it.
    pub(super) tx: Option<SyncSender<Event>>,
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
pub(super) fn read_frames(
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
pub(super) fn connect(
    vsock: vmm::Vsock,
    first: &[u8],
) -> stdio::Result<(Box<dyn Read + Send>, Link)> {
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
pub(super) fn connect_again(on: vmm::Vsock, secret: &[u8], events: &SyncSender<Event>) {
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
pub(super) fn before_hello(from: &mut impl Read) -> Option<Vec<Frame>> {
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
pub(super) fn connect_unix(path: &Path) -> stdio::Result<(Box<dyn Read + Send>, Link)> {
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
pub(super) fn connect_vhost(cid: u32) -> stdio::Result<std::fs::File> {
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
    pub(super) fn boot(
        vmm: Vmm,
        kernel: &Path,
        mut opts: RunOptions,
        stderr: Stdio,
    ) -> Result<Self> {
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
            stdin: Writer::new(Box::new(stdin)),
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
    pub(super) fn secret(&self) -> Option<Secret> {
        *self.secret.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// From now on the frames take the VM's vsock, if it has one (design D3
    /// of `control-over-vsock`), on a connection that presents the
    /// kernel's secret first; a kernel that gave none listens on no vsock.
    pub(super) fn attach(&mut self, vmm: Vmm) -> Result {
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
        self.stdin.replace(Writer::new(writer));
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
    pub(super) fn hello(&mut self, vmm: Vmm, timeout: Duration, channel: &str) -> Result {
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
    pub(super) fn keep_audit(&mut self, frame: &Frame) {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Who sends without a pause does not go again before one who waited.
    #[test]
    fn a_writer_lets_through_who_asked_first() {
        struct To(mpsc::Sender<u8>);
        impl Write for To {
            fn write(&mut self, bytes: &[u8]) -> stdio::Result<usize> {
                let _ = self.0.send(bytes[0]);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> stdio::Result<()> {
                Ok(())
            }
        }
        let (tx, sent) = mpsc::channel();
        let writer = Writer::new(Box::new(To(tx)));
        thread::scope(|s| {
            for _ in 0..200 {
                let other = writer.with(|send| {
                    let asked = lock(&writer.0.turns).0;
                    let other = s.spawn(|| writer.send(b"o"));
                    while lock(&writer.0.turns).0 == asked {
                        thread::yield_now();
                    }
                    send(b"1").unwrap();
                    other
                });
                writer.send(b"2").unwrap();
                other.join().unwrap().unwrap();
                let order: Vec<u8> = sent.try_iter().collect();
                assert_eq!(order, b"1o2");
            }
        });
    }
}
