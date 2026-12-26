//! Connections to cells' ports over the control channel itself (spec
//! `published-ports`), driven frame by frame as `rhizo up` does.

use super::{Event, Vm, run_options, vsock_required};
use crate::vmm::{self, Accel, Vmm};
use crate::{Result, report};
use rhizo_control::audit::Kind;
use rhizo_control::{Body, End, Error, MAX_PIECE, Message, Piece, Request, Run};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

/// Longest wait for anything, as for the cells that print
/// ([`super::answers_past_output`]).
const WAIT: Duration = Duration::from_secs(30);
/// The kernel is told of bytes taken once they are this many: a quarter of
/// what it sends without being told.
const TELL: u32 = 64 << 10;
/// Most bytes sent and not read by the cell yet.
const WINDOW: u32 = 256 << 10;
/// Most connections of a cell.
const PER_CELL: usize = 64;

/// The host's end of an open connection.
#[derive(Debug, Default)]
struct Open {
    cell: u32,
    /// Bytes that came, and how many of them the kernel was told of.
    got: u32,
    told: u32,
    /// Bytes sent, and how many of them the cell read.
    sent: u32,
    read: u32,
    /// What came, kept only for an echo; a flood's bytes are checked as
    /// they come.
    echo: Option<Vec<u8>>,
    shut: bool,
}

/// A control kernel, the connections to its cells and what it sent that
/// nobody took yet.
struct Link<'a> {
    vm: &'a mut Vm,
    open: BTreeMap<u32, Open>,
    reset: BTreeSet<u32>,
    replies: BTreeMap<u32, Message>,
    /// Output by request, and the requests whose cell ended.
    output: BTreeMap<u32, Vec<u8>>,
    ended: BTreeSet<u32>,
}

impl<'a> Link<'a> {
    fn new(vm: &'a mut Vm) -> Self {
        Self {
            vm,
            open: BTreeMap::new(),
            reset: BTreeSet::new(),
            replies: BTreeMap::new(),
            output: BTreeMap::new(),
            ended: BTreeSet::new(),
        }
    }

    /// Takes one frame, if one comes before `deadline`.
    fn step(&mut self, deadline: Instant) -> Result {
        let left = deadline.saturating_duration_since(Instant::now());
        let f = match self.vm.next(left) {
            Some(Event::Frame(f)) => f,
            Some(Event::Text(t)) => {
                self.vm.console.extend(t);
                return Ok(());
            }
            None => return Ok(()),
            other => return Err(format!("the kernel is gone: {other:?}")),
        };
        self.vm.keep_audit(&f);
        match Message::decode(&f).map_err(|e| e.as_str().to_string())? {
            Message::Bytes(piece) => self.bytes(f.id, &piece)?,
            Message::Output { data, .. } => self.output.entry(f.id).or_default().extend(data),
            Message::Ended { .. } => {
                self.ended.insert(f.id);
            }
            reply @ (Message::Done { .. } | Message::Failed { .. }) => {
                if let Some(twice) = self.replies.insert(f.id, reply) {
                    return Err(format!("request {} answered twice: {twice:?}", f.id));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn bytes(&mut self, number: u32, piece: &Piece) -> Result {
        let Some(c) = self.open.get_mut(&number) else {
            return Err(format!("{piece:?} for connection {number}, not open"));
        };
        if c.shut && (!piece.data.is_empty() || piece.end == End::Shut) {
            return Err(format!("connection {number}: {piece:?} after its end"));
        }
        for (&b, i) in piece.data.iter().zip(c.got..) {
            match &mut c.echo {
                Some(echo) => echo.push(b),
                None if u32::from(b) == i % 251 => {}
                None => return Err(format!("connection {number}: byte {i} is {b}")),
            }
        }
        c.read = piece.taken;
        c.got += piece.data.len() as u32;
        match piece.end {
            End::Open => {}
            End::Shut => c.shut = true,
            End::Reset => {
                self.open.remove(&number);
                self.reset.insert(number);
                return Ok(());
            }
        }
        if c.got - c.told >= TELL {
            c.told = c.got;
            let taken = c.got;
            self.send(number, taken, End::Open, Vec::new())?;
        }
        Ok(())
    }

    fn send(&self, connection: u32, taken: u32, end: End, data: Vec<u8>) -> Result {
        let piece = Piece { taken, end, data };
        // Its identifier is of no reply.
        self.vm
            .send(&Request::Bytes { connection, piece }.encode(connection))
    }

    /// Takes frames until `done` holds; `what` it waits for.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) -> Result {
        let deadline = Instant::now() + WAIT;
        while !done(self) {
            if Instant::now() > deadline {
                return Err(format!("{what}: not in {WAIT:?}"));
            }
            self.step(deadline)?;
        }
        Ok(())
    }

    fn reply(&mut self, id: u32, what: &str) -> Result<Message> {
        self.until(what, |l| l.replies.contains_key(&id))?;
        self.replies.remove(&id).ok_or_else(|| what.into())
    }

    /// Starts a cell; returns it and the request that watches it.
    fn start(&mut self, words: &[&str]) -> Result<(u32, u32)> {
        let id = self.vm.submit(&Request::Run(Run {
            image: words[0].into(),
            argv: words.iter().map(|w| Vec::from(*w)).collect(),
            watch: true,
            ..Run::default()
        }))?;
        match self.reply(id, "a reply to `run`")? {
            Message::Done {
                body: Body::Cell(cell),
                ..
            } => Ok((cell, id)),
            other => Err(format!("`run {words:?}`: {other:?}")),
        }
    }

    /// Starts `server 80 mode` and returns it once it listens.
    fn server(&mut self, mode: &str) -> Result<u32> {
        let (cell, id) = self.start(&["server", "80", mode])?;
        self.until("the server's `listening`", |l| {
            l.output.get(&id).is_some_and(|o| o == b"listening\n")
        })?;
        Ok(cell)
    }

    /// Asks for a connection to `cell`; returns its number and the reply.
    fn connect(&mut self, cell: u32, echo: bool) -> Result<(u32, Message)> {
        let number = self.vm.submit(&Request::Connect { cell, port: 80 })?;
        // Its bytes may come right behind the reply.
        let echo = echo.then(Vec::new);
        self.open.insert(
            number,
            Open {
                cell,
                echo,
                ..Open::default()
            },
        );
        let reply = self.reply(number, "a reply to `connect`")?;
        if !matches!(reply, Message::Done { .. }) {
            self.open.remove(&number);
        }
        Ok((number, reply))
    }

    fn connected(&mut self, cell: u32, echo: bool) -> Result<u32> {
        let deadline = Instant::now() + WAIT;
        loop {
            match self.connect(cell, echo)? {
                (number, Message::Done { .. }) => return Ok(number),
                // Its cell accepts them one by one.
                (
                    _,
                    Message::Failed {
                        error: Error::Full, ..
                    },
                ) if Instant::now() < deadline => {}
                (_, other) => return Err(format!("`connect`: {other:?}")),
            }
        }
    }

    /// Sends on each of `numbers` all its window lets.
    fn upload(&mut self, numbers: &[u32]) -> Result {
        for &n in numbers {
            let Some(c) = self.open.get_mut(&n) else {
                return Err(format!("connection {n} was reset"));
            };
            let (from, to) = (c.sent, c.read.saturating_add(WINDOW));
            c.sent = to;
            for at in (from..to).step_by(MAX_PIECE) {
                let len = MAX_PIECE.min((to - at) as usize);
                self.send(n, 0, End::Open, vec![b'u'; len])?;
            }
        }
        Ok(())
    }

    /// Lets a cell compute for a second beside uploads on `numbers`: the
    /// longest it waited for the CPU, and all it waited, in microseconds.
    fn waits_beside(&mut self, numbers: &[u32]) -> Result<[f64; 2]> {
        let (_, watch) = self.start(&["spin", "gap", "1000"])?;
        self.upload_until_end(numbers, watch)?;
        let said = self.output.remove(&watch).unwrap_or_default();
        let said = String::from_utf8_lossy(&said);
        let mut us = said.split_whitespace().map(str::parse);
        match (us.next(), us.next()) {
            (Some(Ok(longest)), Some(Ok(all))) => Ok([longest, all]),
            _ => Err(format!("`spin gap` said {said:?}")),
        }
    }

    /// Uploads on `numbers` until the cell watched as `watch` ends.
    fn upload_until_end(&mut self, numbers: &[u32], watch: u32) -> Result {
        let deadline = Instant::now() + WAIT;
        while !self.ended.contains(&watch) {
            if Instant::now() > deadline {
                return Err(format!("a cell that computes: no end in {WAIT:?}"));
            }
            self.upload(numbers)?;
            self.step(Instant::now() + Duration::from_millis(5))?;
        }
        Ok(())
    }

    /// Scenario "An upload before a cell computes": what moved while no cell
    /// was ready holds nothing back later. Returns the bytes that moved
    /// beside the cell once it ran.
    fn upload_goes_on(&mut self, number: u32) -> Result<u32> {
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            self.upload(&[number])?;
            self.step(Instant::now() + Duration::from_millis(5))?;
        }
        let (_, watch) = self.start(&["spin", "gap", "2000"])?;
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            self.upload(&[number])?;
            self.step(Instant::now() + Duration::from_millis(5))?;
        }
        let before = self.open[&number].read;
        self.upload_until_end(&[number], watch)?;
        match self.open[&number].read - before {
            0 => Err("an upload stopped beside a cell that computes".into()),
            moved => Ok(moved),
        }
    }

    /// Scenario "Sixty-four uploads".
    fn uploads(&mut self) -> Result<String> {
        let had = |[_, waited]: [f64; 2]| 1.0 - waited / 1e6;
        let alone = self.waits_beside(&[])?;
        let sink = self.server("take")?;
        let numbers: Vec<u32> = (0..PER_CELL)
            .map(|_| self.connected(sink, false))
            .collect::<Result<_>>()?;
        let one = self.upload_goes_on(numbers[0])?;
        let beside = self.waits_beside(&numbers)?;
        let read = |l: &Self| -> u64 { numbers.iter().map(|n| u64::from(l.open[n].read)).sum() };
        let bytes = read(self);
        let list = self.list()?;
        let said = format!(
            "an upload moved {one} bytes beside a cell that computes; beside {PER_CELL}, of which \
             their cell read {bytes} bytes, it had \
             {:.0} % of the CPU ({:.0} % alone) and waited {:.1} ms at most; `list` answered in \
             {list:?}",
            100.0 * had(beside),
            100.0 * had(alone),
            beside[0] / 1e3,
        );
        // An equal part, less the sixth that moving takes.
        if had(beside) * 3.0 < had(alone) || bytes == 0 {
            return Err(said);
        }
        let kill = self.vm.submit(&Request::Kill(sink))?;
        self.reply(kill, "a reply to `kill`")?;
        self.until("the resets of the uploads", |l| {
            numbers.iter().all(|n| l.reset.contains(n))
        })?;
        Ok(said)
    }

    /// A connection to `cell`, a flood, that sends already. Asked for the
    /// next only then, the cell keeps up: it fills each connection before it
    /// accepts another, and its listener lets 16 wait.
    fn flooded(&mut self, cell: u32) -> Result<u32> {
        let number = self.connected(cell, false)?;
        self.until("the first bytes of a connection", |l| {
            l.open.get(&number).is_none_or(|c| c.got > 0)
        })?;
        match self.open.contains_key(&number) {
            true => Ok(number),
            false => Err(format!("connection {number} was reset")),
        }
    }

    /// Bytes that came so far from `cell`.
    fn got(&self, cell: u32) -> u64 {
        let own = self.open.values().filter(|c| c.cell == cell);
        own.map(|c| u64::from(c.got)).sum()
    }

    fn list(&mut self) -> Result<Duration> {
        let t0 = Instant::now();
        let id = self.vm.submit(&Request::List)?;
        match self.reply(id, "a reply to `list`")? {
            Message::Done { .. } => Ok(t0.elapsed()),
            other => Err(format!("`list`: {other:?}")),
        }
    }

    /// What goes to a server that sends it back comes back whole, then its
    /// end.
    fn echoes(&mut self) -> Result {
        let cell = self.server("echo")?;
        let number = self.connected(cell, true)?;
        let sent: Vec<u8> = (0..100_000u32).map(|i| (i % 249) as u8).collect();
        for data in sent.chunks(MAX_PIECE) {
            self.send(number, 0, End::Open, data.to_vec())?;
        }
        self.send(number, 0, End::Shut, Vec::new())?;
        self.until("the end of an echo", |l| {
            l.open.get(&number).is_none_or(|c| c.shut)
        })?;
        let back = self.open.remove(&number).and_then(|c| c.echo);
        match back {
            Some(back) if back == sent => Ok(()),
            back => Err(format!(
                "an echo of {} bytes: {:?} came back, or others",
                sent.len(),
                back.map(|b| b.len())
            )),
        }
    }

    /// Scenario "Sixty-four loud connections".
    fn shares(&mut self) -> Result<String> {
        let (loud, single) = (self.server("flood")?, self.server("flood")?);
        let numbers: Vec<u32> = (0..PER_CELL)
            .map(|_| self.flooded(loud))
            .collect::<Result<_>>()?;
        match self.connect(loud, false)? {
            (_, Message::Failed { message, .. })
                if String::from_utf8_lossy(&message).contains("too many connections") => {}
            (_, other) => return Err(format!("connection {}: {other:?}", PER_CELL + 1)),
        }
        self.flooded(single)?;
        // A connection its cell closed, whose client does not until the
        // rest is over.
        let closer = self.server("shut")?;
        let last = self.connected(closer, false)?;
        self.until("the end of a connection its cell closed", |l| {
            l.open.get(&last).is_none_or(|c| c.shut)
        })?;

        // A number in use is refused, and its connection goes on: every
        // byte's place in it is checked as it comes.
        let again = Request::Connect {
            cell: single,
            port: 80,
        };
        self.vm.send(&again.encode(numbers[0]))?;
        match self.reply(numbers[0], "a reply to a repeated number")? {
            Message::Failed {
                error: Error::Invalid,
                ..
            } => {}
            other => return Err(format!("a repeated number: {other:?}")),
        }

        let before = [self.got(loud), self.got(single)];
        let each = |l: &Self| -> Vec<u32> {
            let got = |n| l.open.get(n).map_or(0, |c| c.got);
            numbers.iter().map(got).collect()
        };
        let had = each(self);
        let t0 = Instant::now();
        let quiet = self.start(&["hello"])?.1;
        self.until("a quiet cell's line and end", |l| l.ended.contains(&quiet))?;
        let line = t0.elapsed();
        if self.output.get(&quiet).is_none_or(Vec::is_empty) {
            return Err("a quiet cell's line did not come".into());
        }
        let list = self.list()?;
        // Refused, and recorded.
        self.vm.audit.clear();
        let refused = self.vm.submit(&Request::Scoped {
            root: loud,
            save: false,
            request: Box::new(Request::Connect {
                cell: loud,
                port: 80,
            }),
        })?;
        self.reply(refused, "a reply to a scoped `connect`")?;
        self.until("the record of a refusal", |l| {
            l.vm.audit.iter().any(|r| r.kind == Kind::Scope)
        })?;
        let over = t0 + Duration::from_secs(2);
        while Instant::now() < over {
            self.step(over)?;
        }
        let [many, one] = [self.got(loud) - before[0], self.got(single) - before[1]];
        let least = each(self)
            .iter()
            .zip(&had)
            .map(|(now, had)| now.saturating_sub(*had))
            .min();
        let least = least.unwrap_or(0);
        let said = format!(
            "{PER_CELL} connections of a cell got {many} bytes, at least {least} each, and \
             another cell's one {one}; a quiet cell ended in {line:?}, `list` answered in {list:?}"
        );
        if least == 0 || one * 3 < many {
            return Err(said);
        }

        // The last side of a connection closed, its number is free.
        self.send(last, 0, End::Shut, Vec::new())?;
        self.open.remove(&last);
        self.list()?;

        // Their cell killed, all are reset, and what still comes for them
        // is not answered.
        let kill = self.vm.submit(&Request::Kill(loud))?;
        self.reply(kill, "a reply to `kill`")?;
        self.until("the resets of a killed cell's connections", |l| {
            numbers.iter().all(|n| l.reset.contains(n))
        })?;
        for &n in &numbers {
            self.send(n, 0, End::Open, b"late".to_vec())?;
        }
        self.list()?;
        if let Some(answer) = self.replies.first_key_value() {
            return Err(format!("late bytes got an answer: {answer:?}"));
        }
        Ok(said)
    }
}

/// Beside a connection a cell sends on without pause, the longest a cell
/// that computes for a second waited for the CPU, in microseconds; `None`
/// over a serial line, which has no published ports.
pub(super) fn longest_wait(vm: &mut Vm) -> Result<Option<f64>> {
    if !vm.over_vsock() {
        return Ok(None);
    }
    let mut link = Link::new(vm);
    let loud = link.server("flood")?;
    link.flooded(loud)?;
    let [longest, _] = link.waits_beside(&[])?;
    let kill = link.vm.submit(&Request::Kill(loud))?;
    link.reply(kill, "a reply to `kill`")?;
    Ok(Some(longest))
}

/// Spec `published-ports`, "Equal parts by cell", with what the kernel does
/// of "Connections never mix" and "Bounded connections": over the VM's
/// vsock, since a serial line has no published ports, which the kernel says.
pub(super) fn share_the_way(vmm: Vmm, accel: Accel, kernel: &Path) -> Result {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::start(vmm, kernel, opts, Stdio::null())?;
    let over_vsock = vm.over_vsock();
    let mut link = Link::new(&mut vm);
    let said = if over_vsock {
        link.echoes()?;
        format!("{}; {}", link.shares()?, link.uploads()?)
    } else if vsock_required(vmm, accel) {
        return Err(format!(
            "the frames take no vsock on a CI runner that has it: {}",
            vm.channel
        ));
    } else {
        let cell = link.server("echo")?;
        match link.connect(cell, true)? {
            (_, Message::Failed { message, .. })
                if String::from_utf8_lossy(&message).contains("vsock") => {}
            (_, other) => return Err(format!("`connect` over a serial line: {other:?}")),
        }
        "SKIPPED 64 connections to a cell's port: they need a vsock".into()
    };
    report::text(&format!("[xtask] control: {said}"));
    vm.shutdown();
    Ok(())
}

/// Runs `rhizo` with these words: whether it succeeded, and what it said.
type Rhizo<'a> = dyn Fn(&[&str]) -> Result<(bool, String)> + 'a;

/// `rhizo run --publish` on the VM in `state` (task 2.3 of `publish-ports`):
/// a client of the host gets its bytes back from a cell, and a page whole
/// from one that exits as soon as it sent it; the port shows in `ps`, closes
/// with the cell and is audited; a busy one starts no cell. Over a serial
/// line it is refused, and starts none either.
pub(super) fn through_rhizo(
    run: &Rhizo,
    must: &dyn Fn(bool, &str, &str) -> Result,
    state: &Path,
) -> Result {
    let cells = || -> Result<Vec<String>> {
        let ids = |out: String| {
            let words = out.lines().filter_map(|l| l.split_whitespace().next());
            words
                .filter(|w| w.parse::<u32>().is_ok())
                .map(String::from)
                .collect()
        };
        Ok(ids(run(&["ps"])?.1))
    };
    let held = TcpListener::bind("127.0.0.2:0").map_err(|e| e.to_string())?;
    let at = held.local_addr().map_err(|e| e.to_string())?;
    let port = format!("{}:80", at.port());
    let serve = |mode: &[&str]| {
        let args = ["run", "server", "--detach", "--publish", &port, "--", "80"];
        run(&[&args, mode].concat())
    };
    let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
    let before = cells()?;
    if !console.contains("[rhizo] control frames over vsock") {
        drop(held);
        let (ran, out) = serve(&["echo"])?;
        return must(
            !ran && out.contains("/dev/vhost-vsock") && cells()? == before,
            "`--publish` over a serial line is refused before a cell is made",
            "a failure that names /dev/vhost-vsock, and no new cell in `rhizo ps`",
        );
    }
    let (ran, out) = serve(&["echo"])?;
    must(
        !ran && out.contains(&at.to_string()) && cells()? == before,
        "`--publish` on a busy port fails before a cell is made",
        &format!("a failure that names {at}, and no new cell in `rhizo ps`"),
    )?;
    drop(held);

    let page: Vec<u8> = (0..1 << 20).map(|i| (i % 251) as u8).collect();
    let (ran, out) = serve(&["echo"])?;
    let line = format!("{at} is port 80 of cell ");
    let cell = out.split(&line).nth(1).and_then(|l| l.lines().next());
    must(
        ran && cell.is_some(),
        "`rhizo run --publish` prints the whole address",
        &format!("a line `{line}N`"),
    )?;
    let cell = cell.unwrap_or_default();
    must(
        run(&["ps"])?.1.contains(&format!("{at} -> 80")),
        "`rhizo ps` shows the published port",
        &format!("`{at} -> 80` in a row"),
    )?;
    must(
        fetch(at, &page) == page,
        "1 MiB sent to a published port comes back whole",
        "the bytes sent",
    )?;
    run(&["kill", cell])?;
    must(
        closes(at),
        "a killed cell's port closes",
        "connections refused within 10 seconds",
    )?;
    let (_, out) = run(&["audit", "tail"])?;
    let told = |kind: &str| {
        let named = |l: &str| l.contains(kind) && l.contains(&at.to_string());
        out.lines().any(named)
    };
    must(
        told("host published ") && told("host unpublished ") && run(&["audit", "verify"])?.0,
        "the audit log has the port published and ended",
        &format!("a `published` and an `unpublished` record of {at}, and a whole log"),
    )?;

    // More at once than its listener lets wait.
    let (ran, out) = serve(&["echo", "few"])?;
    let cell = out.split(&line).nth(1).and_then(|l| l.lines().next());
    must(
        ran && fetch(at, b"up") == b"up",
        "a cell whose listener lets 5 wait serves",
        "an echo",
    )?;
    let all = thread::scope(|s| {
        let clients: Vec<_> = (0..20u8)
            .map(|i| s.spawn(move || fetch_once(at, &[i; 100]).is_ok_and(|got| got == [i; 100])))
            .collect();
        clients
            .into_iter()
            .filter_map(|c| c.join().ok())
            .filter(|&ok| ok)
            .count()
    });
    must(
        all == 20,
        "20 clients at once are served by a cell whose listener lets 5 wait",
        &format!("20 echoes at the first try, not {all}"),
    )?;
    run(&["kill", cell.unwrap_or_default()])?;
    must(closes(at), "its port closes", "connections refused")?;

    let (ran, _) = serve(&["send", &page.len().to_string()])?;
    must(
        ran && fetch(at, b"") == page,
        "a page of 1 MiB arrives whole though its cell exits once it sent it",
        "the page",
    )?;
    must(
        closes(at),
        "the port of a cell that exited closes",
        "connections refused within 10 seconds",
    )
}

/// What comes back on a connection to `at` that sends `bytes` and ends its
/// side. A cell that does not listen yet closes it with nothing: asked
/// again, for as long as [`WAIT`].
fn fetch(at: SocketAddr, bytes: &[u8]) -> Vec<u8> {
    let deadline = Instant::now() + WAIT;
    loop {
        match fetch_once(at, bytes) {
            Ok(got) if !got.is_empty() => return got,
            _ if Instant::now() > deadline => return Vec::new(),
            _ => thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// [`fetch`] at the first try.
fn fetch_once(at: SocketAddr, bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let stream = TcpStream::connect(at)?;
    stream.set_read_timeout(Some(WAIT))?;
    let mut got = Vec::new();
    thread::scope(|s| {
        let mut to = &stream;
        let sends = s.spawn(move || {
            let sent = to.write_all(bytes);
            sent.and_then(|()| to.shutdown(Shutdown::Write))
        });
        let read = (&stream).read_to_end(&mut got);
        // A cell that does not listen takes none of them.
        let _ = sends.join();
        read
    })?;
    Ok(got)
}

/// Whether nobody listens on `at` within ten seconds.
fn closes(at: SocketAddr) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(at).is_ok() {
        if Instant::now() > deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Probe: what uploads take from another cell on one CPU.
pub(super) fn probe_uploads(vmm: Vmm, accel: Accel, kernel: &Path) -> Result {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::start(vmm, kernel, opts, Stdio::null())?;
    for round in 0..4 {
        for k in [0usize, 1, 8, 64] {
            for sink in ["take", "flood"] {
                if k == 0 && sink == "flood" {
                    continue;
                }
                let mut l = Link::new(&mut vm);
                let cell = l.server(sink)?;
                let mut numbers = Vec::new();
                for _ in 0..k {
                    numbers.push(if sink == "take" {
                        l.connected(cell, false)?
                    } else {
                        l.flooded(cell)?
                    });
                }
                let up = sink == "take";
                let moved = |l: &Link| -> u64 {
                    let of = |c: &Open| u64::from(if up { c.read } else { c.got });
                    l.open.values().map(of).sum()
                };
                let run = |l: &mut Link, words: &[&str]| -> Result<(u32, f64, f64)> {
                    let (_, watch) = l.start(words)?;
                    let t0 = Instant::now();
                    let deadline = t0 + Duration::from_secs(90);
                    let mut from = None;
                    while !l.ended.contains(&watch) {
                        if Instant::now() > deadline {
                            return Err("probe: no end".into());
                        }
                        if from.is_none() && t0.elapsed() > Duration::from_millis(500) {
                            from = Some((Instant::now(), moved(l)));
                        }
                        if up {
                            l.upload(&numbers)?;
                        }
                        l.step(Instant::now() + Duration::from_millis(5))?;
                    }
                    let mibs = from.map_or(0.0, |(at, n)| {
                        (moved(l) - n) as f64 / at.elapsed().as_secs_f64() / f64::from(1 << 20)
                    });
                    Ok((watch, t0.elapsed().as_secs_f64(), mibs))
                };
                let (w, _, mibs) = run(&mut l, &["spin", "gap", "3000"])?;
                let gap = String::from_utf8_lossy(&l.output.remove(&w).unwrap_or_default())
                    .trim()
                    .to_string();
                let mut lists = Vec::new();
                for _ in 0..if up { 10 } else { 0 } {
                    l.upload(&numbers)?;
                    let (_, w) = l.start(&["spin", "20"])?;
                    let t0 = Instant::now();
                    let id = l.vm.submit(&Request::List)?;
                    while !l.replies.contains_key(&id) {
                        l.step(Instant::now() + Duration::from_millis(1))?;
                    }
                    lists.push(format!("{:.1}", t0.elapsed().as_secs_f64() * 1e3));
                    l.replies.remove(&id);
                    l.until("spin", |l| l.ended.contains(&w))?;
                }
                let (_, took, _) = run(&mut l, &["spin", "1000"])?;
                report::text(&format!(
                    "PROBE {round} {} k={k} gap_us={gap} spin_s={took:.3} mib_s={mibs:.1} lists={}",
                    if up { "up" } else { "down" },
                    lists.join(",")
                ));
                l.kill(cell)?;
            }
        }
    }
    for k in [1usize, 8] {
        for _ in 0..4 {
            let mut l = Link::new(&mut vm);
            let cell = l.server("take")?;
            let mut numbers = Vec::new();
            for _ in 0..k {
                numbers.push(l.connected(cell, false)?);
            }
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_secs(2) {
                l.upload(&numbers)?;
                l.step(Instant::now() + Duration::from_millis(5))?;
            }
            let got: u64 = l.open.values().map(|c| u64::from(c.read)).sum();
            let mibs = got as f64 / t0.elapsed().as_secs_f64() / f64::from(1 << 20);
            report::text(&format!("PROBE-ALONE k={k} mib_s={mibs:.1}"));
            l.kill(cell)?;
        }
    }
    vm.shutdown();
    Ok(())
}

impl Link<'_> {
    fn kill(&mut self, cell: u32) -> Result {
        let kill = self.vm.submit(&Request::Kill(cell))?;
        self.reply(kill, "a reply to `kill`")?;
        self.until("the resets of a killed cell's connections", |l| {
            l.open.values().all(|c| c.cell != cell)
        })
    }
}
