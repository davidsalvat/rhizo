//! A connection to the background server, which relays requests to the
//! control kernel.

use crate::state::{Dir, Info};
use rhizo_control::part::Progress;
use rhizo_control::{Body, Decoder, Item, Message, PREVIOUS, Request, VERSION};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct Client {
    stream: UnixStream,
    decoder: Decoder,
    next_id: u32,
    /// Messages read while waiting for another request's reply.
    pending: VecDeque<(u32, Message)>,
    pub info: Info,
    /// The protocol the kernel speaks: [`VERSION`] or [`PREVIOUS`].
    pub protocol: u8,
    /// The state directory of its VM.
    pub dir: Dir,
}

/// A successful reply: the request's identifier, its body, the kernel's
/// time and the round trip.
#[derive(Debug)]
pub struct Reply {
    pub id: u32,
    pub body: Body,
    pub ns: u64,
    pub round_trip: Duration,
    /// Module children a listing leaves out.
    pub left_out: u32,
}

impl Reply {
    /// What to tell of the cells a listing leaves out, if any.
    pub fn missing(&self) -> Option<String> {
        let n = self.left_out;
        let what = match n {
            0 => return None,
            1 => "module child is",
            _ => "module children are",
        };
        Some(format!(
            "{n} {what} not listed: the kernel is short of memory"
        ))
    }

    /// `<what> in <kernel time> (round trip <host time>)`.
    pub fn timing(&self) -> String {
        format!(
            "{} (round trip {})",
            duration(self.ns),
            duration(self.round_trip.as_nanos() as u64)
        )
    }
}

/// A duration for people: microseconds below 10 ms, else milliseconds.
pub fn duration(ns: u64) -> String {
    if ns < 10_000_000 {
        format!("{:.0} us", ns as f64 / 1e3)
    } else {
        format!("{:.1} ms", ns as f64 / 1e6)
    }
}

/// How to move cells to a kernel of the current protocol (design D20 of
/// `add-cell-hierarchy`).
pub const UPGRADE: &str = "To upgrade: suspend each cell (`rhizo suspend`) and `rhizo save` \
     it, both with the rhizo that started the VM, `rhizo down`, `rhizo up` with the new \
     kernel, `rhizo snapshot upgrade` the files two format versions old, then `rhizo load` \
     them.";

/// The refusal of a kernel of protocol `found`, which this `rhizo` does
/// not speak.
pub fn upgrade(found: u8) -> String {
    if found > VERSION {
        format!(
            "the VM's kernel speaks control protocol {found}, newer than this rhizo \
             ({PREVIOUS} and {VERSION}): use the rhizo built with that kernel"
        )
    } else {
        format!(
            "the VM's kernel speaks control protocol {found}; this rhizo speaks {PREVIOUS} and \
             {VERSION}. {UPGRADE}"
        )
    }
}

/// Whether this `rhizo` speaks `protocol`.
pub fn spoken(protocol: u8) -> bool {
    protocol == VERSION || protocol == PREVIOUS
}

/// Most output of cells held while a reply is waited for.
const MAX_HELD: usize = 16 << 20;

/// Longest `rhizo down` waits for the answer of a kernel whose protocol it
/// does not speak.
const ANSWER_WAIT: Duration = Duration::from_secs(5);

impl Client {
    /// Connects to the VM `rhizo up` started.
    pub fn connect(dir: &Dir) -> Result<Self, String> {
        let (info, protocol) = Self::vm(dir)?;
        if !spoken(protocol) {
            return Err(upgrade(protocol));
        }
        Self::reach(dir, info, protocol)
    }

    /// Asks the VM of `dir` for the power off, whatever protocol its
    /// kernel speaks: the request has no fields, and but for its version
    /// has been the same frame since the first protocol. Returns the VM,
    /// and the reply if this `rhizo` can read it.
    pub fn power_off(dir: &Dir) -> Result<(Info, Option<Reply>), String> {
        let (info, protocol) = Self::vm(dir)?;
        let mut client = Self::reach(dir, info, protocol)?;
        if spoken(protocol) {
            let reply = client.call(&Request::Shutdown)?;
            return Ok((client.info, Some(reply)));
        }
        let mut frame = Request::Shutdown.encode(1);
        frame[2] = protocol;
        let sent = client.stream.write_all(&frame);
        sent.map_err(|e| format!("cannot reach the VM: {e}"))?;
        // Its answer, or the end of the connection: not read before, the
        // frame could be lost with it.
        let wait = client.stream.set_read_timeout(Some(ANSWER_WAIT));
        let _ = wait.and_then(|()| client.stream.read(&mut [0; 64]));
        Ok((client.info, None))
    }

    /// The VM of `dir` and the protocol its kernel speaks.
    fn vm(dir: &Dir) -> Result<(Info, u8), String> {
        let info = Info::read(dir).ok_or_else(|| {
            format!(
                "no Rhizo VM is up (state {}): start one with `rhizo up`",
                dir.0.display()
            )
        })?;
        // A state without one is a server's older than version 4.
        let protocol = info.protocol.unwrap_or(3);
        Ok((info, protocol))
    }

    fn reach(dir: &Dir, info: Info, protocol: u8) -> Result<Self, String> {
        let stream = UnixStream::connect(dir.socket())
            .map_err(|e| format!("cannot reach the VM at {}: {e}", dir.socket().display()))?;
        Ok(Client {
            stream,
            decoder: Decoder::any_version(),
            next_id: 1,
            pending: VecDeque::new(),
            info,
            protocol,
            dir: dir.clone(),
        })
    }

    /// Sends `request`; returns its identifier.
    pub fn send(&mut self, request: &Request) -> Result<u32, String> {
        if cpu_set(request)
            && let Some(why) = shared_cores(&self.info)?
        {
            eprintln!("rhizo: warning: {why}");
        }
        // `connect` took only versions that say every request.
        let frame =
            (request.encode_as(self.protocol, self.next_id)).map_err(|_| upgrade(self.protocol))?;
        self.send_frame(|_| frame)
    }

    /// Sends the frame `encode` makes for the identifier it gets, which is
    /// returned.
    fn send_frame(&mut self, encode: impl FnOnce(u32) -> Vec<u8>) -> Result<u32, String> {
        let id = self.next_id;
        self.next_id += 1;
        let frame = encode(id);
        self.stream
            .write_all(&frame)
            .map_err(|e| format!("the VM's server is gone: {e}"))?;
        Ok(id)
    }

    /// How long [`next`](Self::next) waits for bytes from the kernel
    /// (`None`: for ever). After it gave up the connection is of no use.
    pub fn wait_at_most(&self, time: Option<Duration>) -> Result<(), String> {
        self.stream
            .set_read_timeout(time)
            .map_err(|e| format!("the VM's server: {e}"))
    }

    /// The next message from the kernel, with the identifier of the request
    /// it answers.
    pub fn next(&mut self) -> Result<(u32, Message), String> {
        if let Some(m) = self.pending.pop_front() {
            return Ok(m);
        }
        let mut buf = [0u8; 4096];
        loop {
            let n = self
                .stream
                .read(&mut buf)
                .map_err(|e| format!("lost the VM: {e}"))?;
            if n == 0 {
                return Err("the VM stopped".into());
            }
            for &byte in &buf[..n] {
                match self.decoder.push(byte) {
                    Some(Item::Frame(frame)) if frame.version != self.protocol => {
                        return Err(upgrade(frame.version));
                    }
                    Some(Item::Frame(frame)) => match Message::decode(&frame) {
                        Ok(m) => self.pending.push_back((frame.id, m)),
                        Err(e) => return Err(format!("unreadable reply: {}", e.as_str())),
                    },
                    Some(Item::Bad { error, .. }) => {
                        return Err(format!("unreadable reply: {}", error.as_str()));
                    }
                    Some(Item::Text(_)) | None => {}
                }
            }
            if let Some(m) = self.pending.pop_front() {
                return Ok(m);
            }
        }
    }

    /// Calls `list`, `grants`, `approvals` or `usage` in parts: every row, and the time of all the parts
    /// together.
    pub fn list(&mut self, request: &Request) -> Result<Reply, String> {
        in_parts(request, &mut |r| self.call(r))
    }

    /// Sends `request` and waits for its reply; other messages wait in
    /// line for [`next`](Self::next). A refusal is an error.
    pub fn call(&mut self, request: &Request) -> Result<Reply, String> {
        self.attempt(request)?.map_err(|(error, why)| match error {
            // Which is found out with a list.
            rhizo_control::Error::NoMemory if !lists(request) => why + &crate::image::loaded(self),
            _ => why,
        })
    }

    /// [`call`](Self::call) whose refusal is no error: which, and in words.
    pub fn attempt(
        &mut self,
        request: &Request,
    ) -> Result<Result<Reply, (rhizo_control::Error, String)>, String> {
        let t0 = Instant::now();
        let id = self.send(request)?;
        self.answer(id, t0)
    }

    /// [`call`](Self::call) with the frame `encode` makes: a request to the
    /// server itself, which the protocol does not have.
    pub fn ask(&mut self, encode: impl FnOnce(u32) -> Vec<u8>) -> Result<Reply, String> {
        let t0 = Instant::now();
        let id = self.send_frame(encode)?;
        self.answer(id, t0)?.map_err(|(_, why)| why)
    }

    /// The reply to request `id`, sent at `t0`.
    fn answer(
        &mut self,
        id: u32,
        t0: Instant,
    ) -> Result<Result<Reply, (rhizo_control::Error, String)>, String> {
        let mut other = VecDeque::new();
        let mut held = 0;
        let reply = loop {
            match self.next()? {
                (got, message) if got == id => break message,
                m => {
                    if let Message::Output { data, .. } = &m.1 {
                        held += data.len();
                    }
                    other.push_back(m);
                    if held > MAX_HELD {
                        // A cell's end may be among them.
                        other.append(&mut self.pending);
                        self.pending = other;
                        return Err("cells print too much to wait for a reply".into());
                    }
                }
            }
        };
        let round_trip = t0.elapsed();
        other.append(&mut self.pending);
        self.pending = other;
        match reply {
            Message::Done { ns, body } => Ok(Ok(Reply {
                id,
                body,
                ns,
                round_trip,
                left_out: 0,
            })),
            Message::Failed { error, message, .. } => {
                Ok(Err((error, crate::refusal(error, &message))))
            }
            other => Err(format!("unexpected reply {other:?}")),
        }
    }
}

fn lists(request: &Request) -> bool {
    matches!(
        request,
        Request::List | Request::Usage { .. } | Request::From { .. }
    )
}

/// Whether `request` gives a root an exclusive CPU set.
fn cpu_set(request: &Request) -> bool {
    match request {
        Request::Run(run) => run.placement.cpus != 0,
        Request::Fork { placement, .. } | Request::Load { placement, .. } => placement.cpus != 0,
        Request::Reparent { cpus, .. } => *cpus != 0,
        _ => false,
    }
}

/// Why an exclusive CPU set does not separate hardware on the VM of `info`,
/// if it does not: an error on one started with `--production` (design D7
/// of `contain-speculation`).
fn shared_cores(info: &Info) -> Result<Option<String>, String> {
    let why = "the VM's CPUs are not each on a host core of its own, so cells with an exclusive \
               CPU set may still share hardware with others: start it with `rhizo up --pin`";
    match (info.pinned, info.production) {
        (true, _) => Ok(None),
        (false, false) => Ok(Some(why.into())),
        (false, true) => Err(format!("refused with --production: {why}")),
    }
}

/// A kernel whose parts do not go on.
const STUCK: &str = "the kernel's list does not go on";

/// Every row `request` lists, asked with `call` part after part (design D1
/// of `list-in-parts`).
fn in_parts(
    request: &Request,
    call: &mut dyn FnMut(&Request) -> Result<Reply, String>,
) -> Result<Reply, String> {
    let mut progress = Progress::default();
    let mut all: Option<Reply> = None;
    loop {
        let from = progress.from;
        let mut reply = call(&match *request {
            Request::Usage { cell, .. } => Request::Usage { from, cell },
            _ => Request::From {
                from,
                request: Box::new(request.clone()),
            },
        })?;
        let (more, body) = match reply.body {
            Body::Part {
                next,
                end,
                left_out,
                body,
            } => {
                let more = progress.more(next, end).map_err(|_| STUCK)?;
                // A part that ends the kernel's table says what is missing;
                // else those a part left out came after the listing's end.
                if end != 0 {
                    reply.left_out = left_out.max(all.as_ref().map_or(0, |a| a.left_out));
                } else {
                    reply.left_out = left_out;
                }
                (more, *body)
            }
            other => return Err(format!("unexpected reply {other:?}")),
        };
        reply.body = body;
        let done = match &mut all {
            None => all.insert(reply),
            Some(done) => {
                match (&mut done.body, reply.body) {
                    (Body::List(a), Body::List(b)) => a.extend(b),
                    (Body::Grants(a), Body::Grants(b)) => a.extend(b),
                    (Body::Approvals(a), Body::Approvals(b)) => a.extend(b),
                    (Body::Usage(a), Body::Usage(b)) => a.extend(b),
                    (_, other) => return Err(format!("unexpected reply {other:?}")),
                }
                done.ns += reply.ns;
                done.round_trip += reply.round_trip;
                done.left_out = reply.left_out;
                done
            }
        };
        if !more {
            let done = Reply {
                id: done.id,
                body: core::mem::replace(&mut done.body, Body::None),
                ..*done
            };
            return Ok(done);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhizo_control::{CellInfo, State};
    use std::ops::RangeInclusive;

    fn rows(ids: RangeInclusive<u32>) -> Vec<CellInfo> {
        ids.map(|id| CellInfo {
            id,
            image: b"idle".to_vec(),
            state: State::Running,
            tree: None,
        })
        .collect()
    }

    fn part(next: u32, end: u32, rows: Vec<CellInfo>) -> Body {
        let body = Box::new(Body::List(rows));
        Body::Part {
            next,
            end,
            left_out: 0,
            body,
        }
    }

    /// Output that comes while a reply is waited for is kept for later, up to
    /// a bound.
    #[test]
    fn output_held_for_a_reply_is_bounded() {
        let (stream, mut kernel) = UnixStream::pair().unwrap();
        let info = Info::decode(
            "pid=1\nvmm_pid=1\nvmm=qemu-microvm\narch=x86_64\nmemory_mib=1\ncpus=1\nboot_ms=1\n",
        );
        let mut client = Client {
            stream,
            decoder: Decoder::any_version(),
            next_id: 1,
            pending: VecDeque::new(),
            info: info.unwrap(),
            protocol: VERSION,
            dir: Dir("/nowhere".into()),
        };
        let output = |id| {
            let data = vec![b'x'; 32 << 10];
            Message::Output { cell: 1, data }.encode(id)
        };
        let done = |id| {
            Message::Done {
                ns: 0,
                body: Body::None,
            }
            .encode(id)
        };
        let says = std::thread::spawn(move || {
            kernel.write_all(&[output(99), done(1)].concat()).unwrap();
            let ended = Message::Ended {
                cell: 1,
                state: State::Exited(0),
                signal: None,
            };
            kernel.write_all(&ended.encode(99)).unwrap();
            // Until the client gives up, which it does long before this.
            for _ in 0..4 * MAX_HELD / (32 << 10) {
                if kernel.write_all(&output(99)).is_err() {
                    break;
                }
            }
        });
        client.call(&Request::List).unwrap();
        assert!(matches!(client.next(), Ok((99, Message::Output { .. }))));
        let why = client.call(&Request::List).unwrap_err();
        assert!(why.contains("too much"), "{why}");
        // Nothing of what came is lost, nor out of its place.
        assert!(matches!(
            client.next(),
            Ok((99, Message::Ended { cell: 1, .. }))
        ));
        let mut held = 0;
        while let Ok((99, Message::Output { data, .. })) = client.next() {
            held += data.len();
            if held > MAX_HELD {
                break;
            }
        }
        assert!(held > MAX_HELD);
        drop(client);
        says.join().unwrap();
    }

    /// What `list` returns from a kernel that gives `parts` in turn, with
    /// the numbers it asked from.
    fn listed(parts: Vec<Body>) -> (Result<Reply, String>, Vec<u32>) {
        let mut asked = Vec::new();
        let mut parts = parts.into_iter();
        let reply = in_parts(&Request::List, &mut |request| {
            let Request::From { from, request } = request else {
                panic!("{request:?}")
            };
            assert_eq!(**request, Request::List);
            asked.push(*from);
            Ok(Reply {
                id: asked.len() as u32,
                body: parts.next().expect("no more parts were to be asked for"),
                ns: 10,
                round_trip: Duration::from_millis(1),
                left_out: 0,
            })
        });
        (reply, asked)
    }

    /// The parts of a list make one reply, with the time of all; one that
    /// first only enters module children is asked again from the start,
    /// and cells that keep starting do not keep the listing going.
    #[test]
    fn parts_make_one_list() {
        let (reply, asked) = listed(vec![
            part(0, u32::MAX, Vec::new()),
            part(4, 9, rows(1..=3)),
            part(7, 40, rows(4..=4)),
            part(12, 80, rows(7..=11)),
        ]);
        let reply = reply.unwrap();
        let expected = [rows(1..=3), rows(4..=4), rows(7..=11)].concat();
        assert_eq!(reply.body, Body::List(expected));
        assert_eq!(asked, [0, 0, 4, 7]);
        assert_eq!((reply.ns, reply.round_trip.as_millis()), (40, 4));
        let (reply, asked) = listed(vec![part(4, 0, rows(1..=3))]);
        assert_eq!(reply.unwrap().body, Body::List(rows(1..=3)));
        assert_eq!(asked, [0]);
    }

    /// Children the kernel had no memory to enter are told of: those a part
    /// left out, unless the last one reached the end of the table.
    #[test]
    fn a_list_says_what_it_leaves_out() {
        let short = |next, end, n| {
            let mut part = part(next, end, rows(next - 1..=next - 1));
            if let Body::Part { left_out, .. } = &mut part {
                *left_out = n;
            }
            part
        };
        let missing = |parts| listed(parts).0.unwrap().missing();
        let line = |what| Some(format!("{what} not listed: the kernel is short of memory"));
        let three = line("3 module children are");
        assert_eq!(missing(vec![short(4, 0, 3)]), three);
        assert_eq!(missing(vec![short(4, 0, 1)]), line("1 module child is"));
        assert_eq!(missing(vec![short(4, 0, 0)]), None);
        // Entered between two parts, above the end of the listing.
        assert_eq!(missing(vec![short(4, 9, 3), short(9, 12, 0)]), three);
        assert_eq!(missing(vec![short(4, 9, 3), short(12, 0, 0)]), None);
    }

    /// A reply that is no part, or a part of another list, is refused.
    #[test]
    fn another_reply_is_no_part() {
        assert!(listed(vec![Body::List(Vec::new())]).0.is_err());
        let body = Box::new(Body::Approvals(Vec::new()));
        let other = Body::Part {
            next: 9,
            end: 0,
            left_out: 0,
            body,
        };
        assert!(listed(vec![part(4, 9, rows(1..=3)), other]).0.is_err());
        // Nor does a list end that starts again for ever, or goes back.
        let again = vec![part(0, 9, Vec::new()); 1000];
        assert_eq!(listed(again).0.unwrap_err(), STUCK);
        let back = vec![part(4, 9, rows(1..=3)), part(4, 9, Vec::new())];
        assert_eq!(listed(back).0.unwrap_err(), STUCK);
    }

    /// A kernel of either version the host speaks is asked in parts: version
    /// 8 brought them, and it is the version before.
    #[test]
    fn both_versions_are_asked_in_parts() {
        for protocol in [PREVIOUS, VERSION] {
            let (ours, mut kernel) = UnixStream::pair().unwrap();
            let served = std::thread::spawn(move || {
                let mut decoder = Decoder::any_version();
                let mut byte = [0];
                let frame = loop {
                    kernel.read_exact(&mut byte).unwrap();
                    if let Some(Item::Frame(f)) = decoder.push(byte[0]) {
                        break f;
                    }
                };
                let request = Request::decode(&frame).unwrap();
                let body = match &request {
                    Request::List => Body::List(rows(1..=2)),
                    _ => part(3, 0, rows(1..=2)),
                };
                let reply = Message::Done { ns: 1, body };
                let bytes = reply.encode_as(frame.version, frame.id);
                kernel.write_all(&bytes).unwrap();
                request
            });
            let info = "pid=1\nvmm_pid=1\nvmm=fake\narch=x86_64\nmemory_mib=1\ncpus=1\nboot_ms=1\n";
            let mut client = Client {
                stream: ours,
                decoder: Decoder::any_version(),
                next_id: 1,
                pending: VecDeque::new(),
                info: Info::decode(info).unwrap(),
                protocol,
                dir: Dir(std::path::PathBuf::new()),
            };
            let reply = client.list(&Request::List).unwrap();
            assert_eq!(reply.body, Body::List(rows(1..=2)));
            let whole = served.join().unwrap() == Request::List;
            assert!(!whole, "protocol {protocol}");
        }
    }

    /// Spec `control-plane`, "Old kernel": a VM of a protocol this `rhizo`
    /// does not speak is refused with what to do, and still powered off.
    #[test]
    fn a_vm_of_another_protocol_is_powered_off() {
        for protocol in [PREVIOUS - 1, VERSION + 1] {
            let name = format!("rhizo-down-{}-{protocol}", std::process::id());
            let dir = Dir(std::env::temp_dir().join(name));
            std::fs::create_dir_all(&dir.0).unwrap();
            let listener = std::os::unix::net::UnixListener::bind(dir.socket()).unwrap();
            let info = format!(
                "pid={}\nvmm_pid=1\nvmm=fake\narch=x86_64\nmemory_mib=1\ncpus=1\nboot_ms=1\n\
                 protocol={protocol}\n",
                std::process::id()
            );
            Info::decode(&info).unwrap().write(&dir).unwrap();
            let why = Client::connect(&dir).map(|_| ()).expect_err("refused");
            assert!(why.contains(&format!("protocol {protocol}")), "{why}");
            let vm = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut frame = [0; 12];
                stream.read_exact(&mut frame).unwrap();
                frame
            });
            let (info, reply) = Client::power_off(&dir).unwrap();
            assert_eq!((info.vmm_pid, reply.is_none()), (1, true));
            let frame = [1, b'Z', protocol, 0x0a, 1, 0, 0, 0, 0, 0, 0, 0];
            assert_eq!(vm.join().unwrap(), frame);
            let _ = std::fs::remove_dir_all(&dir.0);
        }
    }

    /// An accelerator's key goes only to a kernel that can prove it has it
    /// (design D2 of `authenticate-broker-link`): one of the version
    /// before gets it, and one of version 11, which this `rhizo` does not
    /// speak, is refused before it so much as connects, saying the kernel
    /// must be newer.
    #[test]
    fn an_accelerator_needs_a_kernel_that_takes_its_key() {
        let dir = Dir(std::env::temp_dir().join(format!("rhizo-key-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(dir.socket()).unwrap();
        listener.set_nonblocking(true).unwrap();
        let text = "vmm_pid=1\nvmm=fake\narch=x86_64\nmemory_mib=1\ncpus=1\nboot_ms=1\n";
        let up = |protocol: u8| {
            let info = format!("pid={}\n{text}protocol={protocol}\n", std::process::id());
            Info::decode(&info).unwrap().write(&dir).unwrap();
            Client::connect(&dir)
        };
        let why = up(11).map(|_| ()).expect_err("refused");
        assert!(
            why.contains("speaks control protocol 11") && why.contains(UPGRADE),
            "{why}"
        );
        let none = listener.accept().unwrap_err();
        assert_eq!(none.kind(), std::io::ErrorKind::WouldBlock, "no connection");
        let mut client = up(PREVIOUS).unwrap();
        let (mut kernel, _) = listener.accept().unwrap();
        let accel = Request::Accel {
            name: b"fake".to_vec(),
            models: vec![[1; 32]],
            budget: rhizo_control::AccelBudget::default(),
            key: rhizo_control::AccelKey([7; 32]),
        };
        let id = client.send(&accel).unwrap();
        let whole = accel.encode_as(PREVIOUS, id).unwrap();
        let mut sent = vec![0; whole.len()];
        kernel.read_exact(&mut sent).unwrap();
        assert_eq!(sent, whole);
        let _ = std::fs::remove_dir_all(&dir.0);
    }

    /// An exclusive CPU set on vCPUs without a host core each: sent with a
    /// warning, and under `--production` not sent at all.
    #[test]
    fn a_cpu_set_needs_whole_cores() {
        let run = |cpus| {
            let placement = rhizo_control::Placement {
                cpus,
                ..rhizo_control::Placement::root()
            };
            Request::Run(rhizo_control::Run {
                placement,
                ..Default::default()
            })
        };
        let reparent = |cpus| Request::Reparent {
            cell: 3,
            to: 0,
            cpus,
        };
        assert!(cpu_set(&run(0b100)) && !cpu_set(&run(0)));
        assert!(cpu_set(&reparent(0b100)) && !cpu_set(&reparent(0)));

        let base = "pid=1\nvmm_pid=1\nvmm=fake\narch=x86_64\nmemory_mib=1\ncpus=4\nboot_ms=1\n";
        let send = |more: &str, request: &Request| {
            let (ours, mut kernel) = UnixStream::pair().unwrap();
            let mut client = Client {
                stream: ours,
                decoder: Decoder::any_version(),
                next_id: 1,
                pending: VecDeque::new(),
                info: Info::decode(&format!("{base}{more}")).unwrap(),
                protocol: VERSION,
                dir: Dir(std::path::PathBuf::new()),
            };
            let said = shared_cores(&client.info);
            let sent = client.send(request);
            drop(client);
            let mut bytes = Vec::new();
            kernel.read_to_end(&mut bytes).unwrap();
            assert_eq!(sent.is_ok(), !bytes.is_empty());
            (said, sent)
        };
        let (said, sent) = send("", &run(0b100));
        assert!(said.unwrap().unwrap().contains("--pin") && sent.is_ok());
        for request in [run(0b100), reparent(0b100)] {
            let (_, sent) = send("production=1\n", &request);
            assert!(sent.unwrap_err().contains("--pin"));
        }
        assert!(
            send("production=1\n", &run(0)).1.is_ok(),
            "no set asked for"
        );
        let (said, sent) = send("production=1\npinned=1\n", &run(0b100));
        assert!(said == Ok(None) && sent.is_ok());
    }
}
