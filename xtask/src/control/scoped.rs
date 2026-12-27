//! Parts of the `control` step: scoped sockets.

use super::*;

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
pub(super) struct Scope(pub(super) Child, PathBuf);

impl Scope {
    pub(super) fn start(rhizo: &Path, state: &Path, cell: u32) -> Result<Self> {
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

    pub(super) fn connect(&self) -> Result<UnixStream> {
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
pub(super) fn send_with(stream: &UnixStream, bytes: &[u8], fd: std::os::fd::RawFd) -> Result {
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
pub(super) fn long_lists(
    rhizo: &Path,
    state: &Path,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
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
pub(super) fn ask(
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
pub(super) fn cell_in(out: &str) -> Result<u32> {
    let mut words = out.split_whitespace().skip_while(|w| *w != "cell");
    let id = words.nth(1).and_then(|n| n.parse().ok());
    id.ok_or_else(|| format!("no cell in {out:?}"))
}

/// A cell that a killed `rhizo` left behind, in `state`, shows in `rhizo ps`,
/// and `rhizo kill` ends it (change `warm-up-at-load`, design D4).
pub(super) fn left_behind(id: &str, state: &str, ok: &dyn Fn(&[&str]) -> Result<String>) -> Result {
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

/// Spec `control-plane`, "Promotion under a scope" (change
/// `refuse-scoped-promotion`): over `stream`, scoped to cell `root`, no new
/// cell may be one that is promoted when its parent ends, nor a copy of a
/// cell the `operator` gave that policy; ending its parent is allowed, and
/// the cell, returned, goes by the operator's decision.
pub(super) fn scoped_promotions(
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
pub(super) fn scoped_transfers(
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
pub(super) fn slow_clients(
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
