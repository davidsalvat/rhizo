//! The proxy's parent (change `confine-package-proxy`): it starts the
//! process that serves, opens its connections and keeps its logs. What that
//! process says is checked as any stranger's: it reads what builders and
//! indexes send.

use super::{
    Config, Line, Lock, MAX_TEXT, NewBuild, OPEN_FILES, Order, Say, Start, Summary, Terms, date,
    hex, is_filename, is_sha256, origin,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Bytes of one line of the child's.
const MAX_LINE: u64 = 1 << 20;
/// How long the child has to answer an order.
const ANSWER: Duration = Duration::from_secs(60);
/// How long a connection may take to open, if a request may take that long.
const CONNECT: Duration = Duration::from_secs(30);
/// Connections opened for one build.
const MAX_OPENED: u32 = 1000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the child may still have of its parent.
#[derive(Debug, Default)]
struct Allowed {
    /// Builds that go on.
    live: u32,
    connections: u32,
    lines: u64,
}

#[derive(Debug)]
struct State {
    dir: PathBuf,
    child: Mutex<Child>,
    /// Why the child is no longer believed.
    failed: Mutex<Option<String>>,
    allowed: Mutex<Allowed>,
}

impl State {
    /// Ends the child, for the first reason given.
    fn fail(&self, why: String) {
        lock(&self.failed).get_or_insert(why);
        let _ = lock(&self.child).kill();
    }

    fn failure(&self) -> String {
        let why = lock(&self.failed).clone();
        format!("the package proxy failed: {}", why.unwrap_or_default())
    }

    /// Reads what the child says until it says something it should not, or
    /// ends.
    fn listen(&self, said: UnixStream, answers: &SyncSender<Say>) -> Result<(), String> {
        let mut said = BufReader::new(said);
        loop {
            let mut line = Vec::new();
            let read = (&mut said).take(MAX_LINE).read_until(b'\n', &mut line);
            let n = match read {
                Err(e) if gone(&e) => 0,
                read => read.map_err(|e| e.to_string())?,
            };
            if n == 0 {
                return Err("its process ended".into());
            }
            if line.pop() != Some(b'\n') {
                return Err("it said a line without end".into());
            }
            {
                let mut allowed = lock(&self.allowed);
                allowed.lines = allowed
                    .lines
                    .checked_sub(1)
                    .ok_or("it said more than its builds can ask")?;
            }
            match serde_json::from_slice(&line).map_err(|_| "it said what is no message")? {
                Say::Log(line) => log(&self.dir, &checked(line)?),
                Say::Failed(why) => return Err(crate::shown(super::clipped(&why).as_bytes())),
                // Nobody waits any more only when the proxy is dropped.
                answer => match answers.try_send(answer) {
                    Ok(()) | Err(TrySendError::Disconnected(_)) => {}
                    Err(TrySendError::Full(_)) => {
                        return Err("it answered what it was not asked".into());
                    }
                },
            }
        }
    }

    /// Opens the connections the child asks for, one at a time: each to one
    /// of `hosts`, which it names with a byte.
    fn open(
        &self,
        mut asked: UnixStream,
        hosts: &[(u8, String); 2],
        limit: Duration,
    ) -> Result<(), String> {
        loop {
            let mut which = [0];
            match asked.read(&mut which) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // The other thread says why.
                Err(e) if gone(&e) => return Ok(()),
                Err(e) => return Err(e.to_string()),
            }
            let (_, host) = hosts
                .iter()
                .find(|(byte, _)| *byte == which[0])
                .ok_or("it asked for a connection to no host of its configuration")?;
            // Counted also when no build goes on: it could ask for ever.
            let live = {
                let mut allowed = lock(&self.allowed);
                allowed.connections = allowed.connections.checked_sub(1).ok_or_else(|| {
                    format!("it asked for more than {MAX_OPENED} connections for a build")
                })?;
                allowed.live > 0
            };
            // One that comes as its build ends is no fault of the child's.
            let opened = match live {
                true => connect(host, limit),
                false => Err("no build goes on".into()),
            };
            match answer(&asked, opened.as_ref()) {
                Err(e) if gone(&e) => return Ok(()),
                answered => answered.map_err(|e| e.to_string())?,
            }
        }
    }
}

/// Adds `line` to the log of today in `dir`.
fn log(dir: &Path, line: &Value) {
    let path = dir.join(format!("proxy-{}.jsonl", date(crate::keys::now())));
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        // One write, not one for each piece of the JSON: nobody reads half a
        // line, and a command killed here leaves none.
        let _ = f.write_all(format!("{line}\n").as_bytes());
    }
}

/// Whether `e` says that the child ended: a socket whose other end closed
/// with something unread is reset, and one written to then is broken.
fn gone(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
    )
}

/// `line` for the log, if its texts are as short as the child keeps them.
fn checked(line: Line) -> Result<Value, String> {
    let texts = [
        &line.build,
        &line.client,
        &line.method,
        &line.path,
        &line.decision,
        &line.reason,
        &line.upstream,
        &line.sha256,
    ];
    // Room for what `clipped` adds.
    if texts.iter().any(|t| t.chars().count() > MAX_TEXT + 40) {
        return Err("it said a text longer than the log keeps".into());
    }
    let mut value = json!({ "time": crate::keys::now() });
    let line = serde_json::to_value(line).map_err(|e| e.to_string())?;
    if let (Value::Object(all), Value::Object(line)) = (&mut value, line) {
        all.extend(line);
    }
    Ok(value)
}

/// A connection to `host` (`name:port`), within `limit` once its name is
/// known.
fn connect(host: &str, limit: Duration) -> Result<TcpStream, String> {
    let at = |e: io::Error| format!("{host}: {e}");
    let addrs = host.to_socket_addrs().map_err(at)?;
    let deadline = Instant::now() + limit;
    let mut last = format!("{host}: no address");
    for addr in addrs {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match TcpStream::connect_timeout(&addr, left) {
            Ok(s) => return s.set_nodelay(true).map(|()| s).map_err(at),
            Err(e) => last = at(e),
        }
    }
    Err(last)
}

/// Answers the child: whether it gets a connection and the length of the
/// text that follows, a byte each, the socket passed with them.
fn answer(asked: &UnixStream, opened: Result<&TcpStream, &String>) -> io::Result<()> {
    let why = opened.err().map_or(&[][..], |why| why.as_bytes());
    let why = &why[..why.len().min(255)];
    let head = [u8::from(opened.is_ok()), why.len() as u8];
    let mut iov = libc::iovec {
        iov_base: head.as_ptr().cast_mut().cast(),
        iov_len: head.len(),
    };
    let mut control = [0u64; 4];
    // SAFETY: an all-zero `msghdr` names nothing; `msg` then names `head`,
    // which `sendmsg` only reads, and `control`, which is aligned and has
    // room for the one message built in it, of one descriptor.
    let sent = unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        if let Ok(stream) = opened {
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = libc::CMSG_SPACE(4) as _;
            let c = libc::CMSG_FIRSTHDR(&msg);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(4) as _;
            libc::CMSG_DATA(c)
                .cast::<RawFd>()
                .write_unaligned(stream.as_raw_fd());
        }
        libc::sendmsg(asked.as_raw_fd(), &msg, libc::MSG_NOSIGNAL)
    };
    match sent {
        2 => (&*asked).write_all(why),
        _ => Err(io::Error::last_os_error()),
    }
}

/// What [`Proxy::start`] finds on the host, given in tests.
#[derive(Debug, Clone, Copy)]
pub struct Host {
    /// What the process runs.
    pub command: &'static str,
    /// How long it has to take and answer an order.
    pub answer: Duration,
    /// Whether the kernel can keep it from the operator's files.
    pub keeps_files: bool,
}

/// A running proxy: a process that serves, and ends with this.
#[derive(Debug)]
pub struct Proxy {
    state: Arc<State>,
    /// Orders go one at a time, each with its answer.
    orders: Mutex<(UnixStream, Receiver<Say>)>,
    builds: Mutex<HashMap<String, (String, Lock, Instant)>>,
    audit: PathBuf,
    config: Config,
    addr: SocketAddr,
    answer: Duration,
    terms: Terms,
    keeps_files: bool,
}

impl Proxy {
    /// Starts a proxy on `listen` (never an unspecified address), keeping
    /// its cache and logs in `dir` and build summaries in the audit log in
    /// `audit`; `offline`, it serves the cache alone.
    ///
    /// It ends with the thread that calls this, which must be the one that
    /// waits for its builds: the main one.
    pub fn start(
        config: Config,
        listen: SocketAddr,
        dir: &Path,
        audit: &Path,
        terms: Terms,
    ) -> Result<Proxy, String> {
        let host = Host {
            command: super::COMMAND,
            answer: ANSWER,
            keeps_files: crate::confine::keeps_files(),
        };
        Self::launch(config, listen, dir, audit, terms, host)
    }

    /// [`start`](Self::start) on `host`.
    pub(super) fn launch(
        config: Config,
        listen: SocketAddr,
        dir: &Path,
        audit: &Path,
        terms: Terms,
        host: Host,
    ) -> Result<Proxy, String> {
        if !host.keeps_files && !terms.open_files {
            return Err(format!(
                "this kernel cannot keep it from your files: Landlock (Linux 5.13) is missing or \
                 off; {OPEN_FILES} accepts that"
            ));
        }
        let Host {
            command,
            answer,
            keeps_files,
        } = host;
        if listen.ip().is_unspecified() {
            return Err(format!(
                "{listen}: the proxy listens only where the guest reaches the host, never on all interfaces"
            ));
        }
        std::fs::create_dir_all(dir.join("cache/sha256"))
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let host = |url: &str| origin(url).ok_or_else(|| format!("`{url}` is no https:// URL"));
        let hosts = [
            (super::INDEX, host(&config.index)?),
            (super::FILES, host(&config.files)?),
        ];
        let start = Start {
            roots: super::roots(&config)?,
            config: config.clone(),
            dir: dir.to_path_buf(),
            offline: terms.offline,
            confine_files: keeps_files,
        };
        let listener =
            TcpListener::bind(listen).map_err(|e| format!("cannot listen on {listen}: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let pair = || UnixStream::pair().map_err(|e| format!("a socket pair: {e}"));
        let ((orders, theirs), (asked, asks)) = (pair()?, pair()?);
        let given = [theirs.as_raw_fd(), asks.as_raw_fd(), listener.as_raw_fd()];
        // This program, even if its file was replaced since it started.
        let mut cmd = Command::new("/proc/self/exe");
        cmd.arg(command)
            .args(given.map(|fd| fd.to_string()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // The signal comes when this *thread* ends, not the process: one
        // that ends during the build would take the proxy with it.
        xtask::vmm::ends_with_this_thread(&mut cmd, libc::SIGKILL);
        let before_exec = move || {
            // SAFETY: these calls are async-signal-safe and touch no memory.
            let ok = unsafe {
                libc::setsid() != -1
                    && given
                        .iter()
                        .all(|&fd| libc::fcntl(fd, libc::F_SETFD, 0) != -1)
            };
            ok.then_some(()).ok_or_else(io::Error::last_os_error)
        };
        // SAFETY: `before_exec` allocates nothing and takes no lock.
        unsafe { cmd.pre_exec(before_exec) };
        let child = cmd
            .spawn()
            .map_err(|e| format!("cannot start its process: {e}"))?;
        // Its ends are its own: they close when it ends.
        drop((theirs, asks, listener));
        let state = Arc::new(State {
            dir: dir.to_path_buf(),
            child: Mutex::new(child),
            failed: Mutex::new(None),
            allowed: Mutex::new(Allowed {
                // Those of no build, and its first word and last.
                lines: u64::from(config.max_strangers) + 3,
                ..Allowed::default()
            }),
        });
        let said = orders.try_clone().map_err(|e| e.to_string())?;
        // An order may be longer than the socket holds.
        orders
            .set_write_timeout(Some(answer))
            .map_err(|e| e.to_string())?;
        // It answers an order at a time: more would wait here in memory.
        let (answers, answered) = sync_channel(1);
        let (at, opens) = (Arc::clone(&state), Arc::clone(&state));
        std::thread::spawn(move || {
            if let Err(why) = at.listen(said, &answers) {
                at.fail(why);
            }
        });
        let limit = CONNECT.min(config.request_time);
        std::thread::spawn(move || {
            if let Err(why) = opens.open(asked, &hosts, limit) {
                opens.fail(why);
            }
        });
        let proxy = Proxy {
            state,
            orders: Mutex::new((orders, answered)),
            builds: Mutex::new(HashMap::new()),
            audit: audit.to_path_buf(),
            config,
            addr,
            answer,
            terms,
            keeps_files,
        };
        match proxy.order(&Order::Start(start))? {
            Say::Ready => Ok(proxy),
            _ => Err(proxy.misled()),
        }
    }

    /// Gives the child an order; what it answers.
    fn order(&self, order: &Order) -> Result<Say, String> {
        let mut orders = lock(&self.orders);
        let line = serde_json::to_string(order).map_err(|e| e.to_string())?;
        let told = orders.0.write_all(format!("{line}\n").as_bytes());
        // One that ended cannot be told, and the reason comes in place of
        // the answer; one that does not read leaves the order half said.
        let deaf = told.is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock);
        let answered = match deaf {
            true => None,
            false => orders.1.recv_timeout(self.answer).ok(),
        };
        answered.ok_or_else(|| {
            self.state.fail("it does not answer".into());
            self.state.failure()
        })
    }

    /// The child answered something else than it was asked.
    fn misled(&self) -> String {
        self.state.fail("it gave the wrong answer".into());
        self.state.failure()
    }

    /// What to tell the operator who gave [`OPEN_FILES`].
    pub fn accepted(&self) -> Option<&'static str> {
        self.terms.open_files.then_some(match self.keeps_files {
            true => "--proxy-can-change-my-files: not needed, this kernel keeps the package proxy from your files",
            false => "--proxy-can-change-my-files: the package proxy can read and change your files",
        })
    }

    /// Where it listens.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Registers build `build` with its lockfile; returns its token.
    pub fn register(&self, build: &str, pins: Lock) -> Result<String, String> {
        let token = hex(&crate::keys::random::<16>()?);
        {
            let mut allowed = lock(&self.state.allowed);
            allowed.live += 1;
            allowed.connections = MAX_OPENED;
            // Its requests, the one past them, and the answers to both
            // orders.
            allowed.lines += u64::from(self.config.max_requests) + 3;
        }
        let order = Order::Register {
            token: token.clone(),
            build: NewBuild {
                name: build.into(),
                lock: pins.clone(),
            },
        };
        match self.order(&order)? {
            Say::Registered => {}
            _ => return Err(self.misled()),
        }
        lock(&self.builds).insert(token.clone(), (build.into(), pins, Instant::now()));
        Ok(token)
    }

    /// Ends the build of `token`: its token dies, what it still asks for
    /// stops, and its summary goes into the audit log. An error if the
    /// build took longer than it may: its token was dead already, perhaps before
    /// the caller was ready for that.
    pub fn end(&self, token: &str) -> Result<Summary, String> {
        let (build, pins, started) = lock(&self.builds)
            .remove(token)
            .ok_or("no live build has this token")?;
        let late = started.elapsed() >= self.config.build_time;
        lock(&self.state.allowed).live -= 1;
        let Say::Ended(summary) = self.order(&Order::End(token.into()))? else {
            return Err(self.misled());
        };
        let known =
            |(name, sha): &(String, String)| is_filename(name) && is_sha256(sha) && pins.pins(sha);
        if !summary.files.iter().all(known) {
            return Err(self.misled());
        }
        let files: Vec<Value> = summary
            .files
            .iter()
            .map(|(name, sha)| json!({ "name": name, "sha256": sha }))
            .collect();
        crate::audit::append_host(
            &self.audit,
            &json!({
                "kind": "proxy-build",
                "build": build,
                // The counts are what the proxy's process says: nothing is
                // decided on them.
                "said_by": "proxy",
                "proxy_can_change_my_files": self.terms.open_files,
                "files_confined": self.keeps_files,
                "served": summary.served,
                "denied": summary.denied,
                "hash_mismatches": summary.mismatches,
                "upstream_errors": summary.upstream_errors,
                "files": files,
            }),
        )?;
        match late {
            true => Err(format!(
                "the build took longer than {:?}",
                self.config.build_time
            )),
            false => Ok(summary),
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let mut child = lock(&self.state.child);
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::tests::{OFFLINE, ask, cached, get, host, temp};

    fn listen() -> SocketAddr {
        "127.0.0.1:0".parse().unwrap()
    }

    /// Processes and their parents, sessions and terminals.
    fn processes() -> Vec<[i32; 4]> {
        let stat = |e: std::fs::DirEntry| {
            let text = std::fs::read_to_string(e.path().join("stat")).ok()?;
            let words: Vec<&str> = text.rsplit_once(") ")?.1.split(' ').collect();
            // One that ended and is not waited for is no longer there.
            (words[0] != "Z").then_some(())?;
            let n = |i: usize| words[i].parse().ok();
            Some([text.split(' ').next()?.parse().ok()?, n(1)?, n(3)?, n(4)?])
        };
        std::fs::read_dir("/proc")
            .unwrap()
            .filter_map(|e| stat(e.ok()?))
            .collect()
    }

    fn within(limit: Duration, what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + limit;
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Whoever reads the log while the proxy writes it finds whole lines.
    #[test]
    fn proxy_logs_a_line_at_once() {
        let dir = temp("lines");
        let path = dir.join(format!("proxy-{}.jsonl", date(crate::keys::now())));
        let done = std::sync::atomic::AtomicBool::new(false);
        let relaxed = std::sync::atomic::Ordering::Relaxed;
        let (mut reads, mut torn) = (0, 0);
        std::thread::scope(|s| {
            s.spawn(|| {
                // Files within a page: the system may show a write that
                // crosses into another page in two steps.
                for _ in 0..500 {
                    let _ = std::fs::remove_file(&path);
                    for i in 0..10 {
                        let build = "a".repeat(32);
                        log(
                            &dir,
                            &json!({ "build": build, "decision": "served", "n": i }),
                        );
                    }
                }
                done.store(true, relaxed);
            });
            while !done.load(relaxed) {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                reads += 1;
                torn += u32::from(!text.is_empty() && !text.ends_with('\n'));
            }
        });
        assert_eq!(torn, 0, "of {reads} reads");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The process that serves holds what it was given and no terminal.
    #[test]
    fn proxy_process_holds_only_what_it_is_given() {
        // One the parent forgot to close at `exec`.
        let forgotten = std::fs::File::open("/dev/zero").unwrap();
        // SAFETY: the descriptor is open, and only its flag changes.
        unsafe { libc::fcntl(forgotten.as_raw_fd(), libc::F_SETFD, 0) };
        let dir = temp("held");
        let config = Config::default();
        let said = Proxy::launch(config, listen(), &dir, &dir, OFFLINE, host("__test-held"));
        let said = said.unwrap_err();
        let held: Vec<&str> = said.rsplit(": ").next().unwrap().split(' ').collect();
        let of = |what: &str| held.iter().filter(|h| h.starts_with(what)).count();
        // The last is the listing itself.
        assert_eq!(
            (of("socket:"), of("/dev/null"), of("/proc/"), held.len()),
            (3, 3, 1, 7),
            "{said}"
        );
        let (proxy, _, kept) = cached("terminal", Config::default(), 1);
        let pid = lock(&proxy.state.child).id() as i32;
        let [_, _, session, terminal] = *processes().iter().find(|p| p[0] == pid).expect("it runs");
        assert_eq!((session, terminal), (pid, 0));
        for dir in [dir, kept] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Without the kernel's file rules it starts only if the operator
    /// accepts that, which the output and the audit log say.
    #[test]
    fn proxy_without_file_rules_needs_the_option() {
        let dir = temp("rules");
        let start = |open_files, keeps_files| {
            let terms = Terms {
                offline: true,
                open_files,
            };
            let host = Host {
                keeps_files,
                ..host(super::super::COMMAND)
            };
            let audit = dir.join("audit");
            Proxy::launch(Config::default(), listen(), &dir, &audit, terms, host)
        };
        let refused = start(false, false).unwrap_err();
        assert!(
            refused.contains("Landlock") && refused.contains(OPEN_FILES),
            "{refused}"
        );
        assert_eq!(start(false, true).unwrap().accepted(), None);
        let pins = Lock::parse(&format!("demo==1.0 --hash=sha256:{}", "a".repeat(64))).unwrap();
        for keeps_files in [true, false] {
            let proxy = start(true, keeps_files).unwrap();
            let said = proxy.accepted().unwrap();
            assert_eq!(said.contains("can read and change"), !keeps_files);
            // The rest holds even then.
            let pid = lock(&proxy.state.child).id();
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
            assert!(status.contains("Seccomp:\t2"), "{status}");
            assert!(status.contains("CapEff:\t0000000000000000"), "{status}");
            let token = proxy.register("demo", pins.clone()).unwrap();
            proxy.end(&token).unwrap();
        }
        let log: String = std::fs::read_dir(dir.join("audit"))
            .unwrap()
            .filter_map(|e| std::fs::read_to_string(e.ok()?.path()).ok())
            .collect();
        for confined in [true, false] {
            assert!(
                log.contains(&format!("\"files_confined\":{confined}")),
                "{log}"
            );
        }
        assert_eq!(log.matches("\"proxy_can_change_my_files\":true").count(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// It ends with its parent, however that ends, also if it reads nothing
    /// the parent sends.
    #[test]
    fn proxy_process_ends_with_its_parent() {
        for command in [super::super::COMMAND, "__test-deaf"] {
            let dir = temp(&format!("orphan{command}"));
            let mut parent = Command::new("/proc/self/exe")
                .args(["__test-parent", command])
                .arg(&dir)
                .stdin(Stdio::null())
                .spawn()
                .unwrap();
            let mut child = 0;
            within(Duration::from_secs(60), "no proxy started", || {
                let all = processes();
                let of = all.iter().find(|p| p[1] == parent.id() as i32);
                child = of.map_or(0, |p| p[0]);
                // Past its `exec`: what runs before is still the parent's.
                std::fs::read(format!("/proc/{child}/cmdline"))
                    .is_ok_and(|c| c.windows(command.len()).any(|w| w == command.as_bytes()))
            });
            // SIGKILL: nothing of the parent's runs any more.
            parent.kill().unwrap();
            parent.wait().unwrap();
            within(Duration::from_secs(20), "it outlives its parent", || {
                !processes().iter().any(|p| p[0] == child)
            });
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// The signal that ends it with its parent is the starting thread's:
    /// threads that end during a build are other ones.
    #[test]
    fn proxy_process_outlives_other_threads() {
        let (proxy, path, dir) = cached("threads", Config::default(), 1);
        for _ in 0..3 {
            let another = "demo==1.0 --hash=sha256:".to_string() + &"b".repeat(64);
            let another = Lock::parse(&another).unwrap();
            std::thread::scope(|s| {
                s.spawn(|| {
                    let token = proxy.register("another", another).unwrap();
                    proxy.end(&token).unwrap();
                });
            });
            assert_eq!(get(&proxy, &path, "*/*").0, 200);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A process that breaks the rules fails its build, and is ended.
    #[test]
    fn proxy_process_that_misbehaves_fails_the_build() {
        for (fault, why) in [
            ("ends", "its process ended"),
            ("unheard", "its process ended"),
            ("unanswered", "its process ended"),
            ("garbage", "no message"),
            ("field", "no message"),
            ("endless", "without end"),
            ("long", "longer than the log keeps"),
            ("much", "more than its builds can ask"),
            ("answer", "the wrong answer"),
            ("unasked", "what it was not asked"),
            ("unread", "does not answer"),
            ("file", "the wrong answer"),
            ("host", "to no host"),
            ("connections", "more than 1000 connections"),
        ] {
            let dir = temp(&format!("fault-{fault}"));
            // Nobody listens there: each connection asked for is refused.
            let config = Config {
                index: "https://127.0.0.1:1/simple/".into(),
                files: "https://127.0.0.1:1/".into(),
                max_requests: 5,
                ..Config::default()
            };
            let command: &'static str = Box::leak(format!("__test-{fault}").into_boxed_str());
            let mut host = host(command);
            // More than a socket holds, to one that does not read it.
            let mut pins = Lock::parse(&format!("demo==1.0 --hash=sha256:{}", "a".repeat(64)));
            if fault == "unread" {
                host.answer = Duration::from_secs(10);
                let line = |n| format!("demo{n}==1.0 --hash=sha256:{}\n", "a".repeat(64));
                pins = Lock::parse(&(0..20_000).map(line).collect::<String>());
            }
            let proxy = Proxy::launch(
                config,
                listen(),
                &dir.join("proxy"),
                &dir.join("audit"),
                Terms::default(),
                host,
            )
            .unwrap();
            let failed = proxy
                .register("demo", pins.unwrap())
                .and_then(|token| {
                    if fault == "unasked" {
                        within(Duration::from_secs(20), "it is believed", || {
                            lock(&proxy.state.failed).is_some()
                        });
                    }
                    proxy.end(&token)
                })
                .expect_err(fault);
            assert!(failed.contains(why), "{fault}: {failed}");
            let mut child = lock(&proxy.state.child);
            within(Duration::from_secs(20), "it goes on", || {
                child.try_wait().unwrap().is_some()
            });
            drop(child);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A client waiting for a proxy that is gone is told at once.
    #[test]
    fn proxy_dropped_takes_its_clients_with_it() {
        let (proxy, path, dir) = cached("dropped", Config::default(), 32 << 20);
        let mut client = ask(&proxy, &path);
        client.read_exact(&mut [0]).unwrap();
        let addr = proxy.addr();
        drop(proxy);
        let _ = client.read_to_end(&mut Vec::new());
        assert!(TcpStream::connect(addr).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
