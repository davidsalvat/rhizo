//! The network card as the host uses it: polling it while cells run,
//! and snapshots sent to and fetched from the host through it.

use super::*;

impl Host {
    /// Polls the network card when it is due (every scheduling step at most
    /// once per [`WIRE_PERIOD_NS`]), and reports a new address.
    ///
    /// Inlined: every scheduling step checks the deadline, and only a due
    /// poll pays for a call.
    #[inline(always)]
    pub(super) fn poll_wire(&mut self, now: u64) {
        if now >= self.wire_due {
            self.poll_wire_due(now);
        }
    }

    /// [`poll_wire`](Self::poll_wire) once due; also refuses the adds
    /// waiting past their deadline, tries again shares and input left for later, and
    /// polls the accelerators' link and the disk.
    #[inline(never)]
    fn poll_wire_due(&mut self, now: u64) {
        if self.approvals.is_some() {
            self.expire_approvals(now);
        }
        self.reshare_late();
        super::handles::input_late(now);
        let _p = cost::scope(Part::Net);
        let (delay, addr) = with_net(|net| {
            // What the kernel's own calls looked at since the last poll:
            // no cell waits for it, and a transfer that waits for bytes
            // looks thousands of times a second.
            net.end_call(|| None);
            (crate::wire::poll(net, now), net.wire_addr())
        });
        // As often as the wire needs, but not more than once per period,
        // and at least every millisecond for frames nobody waits for yet.
        self.wire_due = now + delay.unwrap_or(u64::MAX).clamp(WIRE_PERIOD_NS, 1_000_000);
        self.wire_delay = delay;
        self.wire_addr = addr;
        self.poll_accel();
        if crate::disk::busy() {
            self.poll_disk(now);
        }
        let packed = addr.map_or(0, u32::from_be_bytes);
        if WIRE_ADDR.swap(packed, Ordering::Relaxed) != packed
            && let Some(a) = addr
        {
            use core::fmt::Write;
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(&mut BootConsole),
                "net: address {}.{}.{}.{}",
                a[0],
                a[1],
                a[2],
                a[3]
            );
        }
    }

    /// Polls the network card until it has an address, at most
    /// `timeout_ns`; returns the address.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn wire_address(&mut self, timeout_ns: u64) -> Option<[u8; 4]> {
        let end = now_ns().saturating_add(timeout_ns);
        loop {
            let now = now_ns();
            self.wire_due = 0;
            self.poll_wire(now);
            if self.wire_addr.is_some() || self.wire_delay.is_none() || now >= end {
                return self.wire_addr;
            }
            idle_until(now + WIRE_PERIOD_NS * 50);
        }
    }

    /// Sends `request` to `port` at `ip` over TCP through the network
    /// card, closes its sending side, and returns what comes back until
    /// the other end closes (the in-kernel tests' plain HTTP requests to
    /// the host, and `accel.api_cache_writes`'s to the fake API).
    #[cfg(any(feature = "ktest", feature = "bench-cell"))]
    pub fn exchange(
        &mut self,
        ip: [u8; 4],
        port: u16,
        request: &[u8],
    ) -> Result<Vec<u8>, Transfer> {
        let way = Way::Ask {
            shut: false,
            answer: Vec::new(),
        };
        let mut stream = Stream::open(ip, port, request.to_vec(), way)?;
        loop {
            if let Some(end) = self.part(&mut stream, u64::MAX) {
                return end.map(|()| stream.bytes());
            }
        }
    }

    /// Moves `stream` until it is done, fails, or `until_ns` passes (one
    /// turn at least); returns `None` while it goes on, else its end. Its
    /// socket is released at its end; one let go before is
    /// [`cut`](Self::cut).
    pub fn part(&mut self, stream: &mut Stream, until_ns: u64) -> Option<Result<(), Transfer>> {
        self.part_of(stream, None, until_ns)
    }

    /// [`part`](Self::part) of a stream that sends the file of a save
    /// (`from`), read from the snapshot beside it while its cell has that.
    pub fn part_of(
        &mut self,
        stream: &mut Stream,
        mut from: Option<(&mut saves::Saved, Option<&Snapshot>)>,
        until_ns: u64,
    ) -> Option<Result<(), Transfer>> {
        let end = loop {
            let now = now_ns();
            match self.turn(stream, &mut from, now) {
                Ok(true) => break Ok(()),
                Ok(false) if now >= until_ns => return None,
                Ok(false) => {}
                Err(e) => break Err(e),
            }
        };
        with_net(|net| net.release(stream.socket));
        Some(end)
    }

    /// One turn of `stream`: the card polled, then the connection, the
    /// token or its bytes moved. Returns whether it is done; fails once
    /// fewer than [`TRANSFER_STEP`] bytes moved in [`TRANSFER_STALL_NS`].
    fn turn(
        &mut self,
        stream: &mut Stream,
        from: &mut Option<(&mut saves::Saved, Option<&Snapshot>)>,
        now: u64,
    ) -> Result<bool, Transfer> {
        use rhizo_net::Error;
        if now - stream.last > TRANSFER_STALL_NS {
            return Err(Transfer::Stalled);
        }
        self.wire_due = 0;
        self.poll_wire(now);
        let h = stream.socket;
        let moved = with_net(|net| {
            if !stream.connected {
                return match net.connect(h, &stream.to) {
                    Ok(()) => {
                        stream.connected = true;
                        Ok(Some(TRANSFER_STEP))
                    }
                    Err(Error::InProgress | Error::Again) => Ok(Some(0)),
                    Err(e) => Err(Transfer::Net(e)),
                };
            }
            if stream.told < stream.token.len() {
                return match net.send(h, &stream.token[stream.told..], None) {
                    Ok(n) => {
                        stream.told += n;
                        Ok(Some(n))
                    }
                    Err(Error::Again) => Ok(Some(0)),
                    Err(e) => Err(Transfer::Net(e)),
                };
            }
            stream.way.step(net, h, from)
        })?;
        let Some(n) = moved else {
            return Ok(true);
        };
        if n == 0 {
            core::hint::spin_loop();
        }
        stream.moving += n;
        if stream.moving >= TRANSFER_STEP {
            (stream.last, stream.moving) = (now, 0);
        }
        Ok(false)
    }
}

/// A transfer between the host and the kernel through the network card,
/// moved in parts ([`Host::part`]).
pub struct Stream {
    socket: rhizo_net::Handle,
    to: rhizo_net::Addr,
    /// Sent first; how much of it went.
    token: Vec<u8>,
    told: usize,
    connected: bool,
    /// When [`TRANSFER_STEP`] bytes last moved, and those moved since.
    last: u64,
    moving: usize,
    way: Way,
}

impl Stream {
    /// Opens a transfer that sends `bytes` to `port` at `ip` over TCP
    /// through the network card (design D2 of `snapshots-on-disk`: how a
    /// snapshot file leaves the kernel), after `token`. It moves in parts
    /// ([`part`](Self::part), task 2.2 of `speed-up-snapshot-transfers`)
    /// and is done once the host has every byte and closed its end.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn sending(ip: [u8; 4], port: u16, token: u64, bytes: Vec<u8>) -> Result<Self, Transfer> {
        let way = Way::Out {
            bytes,
            sent: 0,
            shut: false,
        };
        Self::open(ip, port, token.to_le_bytes().to_vec(), way)
    }

    /// Opens a transfer that sends the file of a save as
    /// [`sending`](Self::sending) does, read as it goes
    /// ([`part_of`](Host::part_of)).
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn file(ip: [u8; 4], port: u16, token: u64) -> Result<Self, Transfer> {
        let way = Way::File { shut: false };
        Self::open(ip, port, token.to_le_bytes().to_vec(), way)
    }

    /// Opens a transfer that receives `size` bytes from `port` at `ip`
    /// over TCP through the network card (design D2 of
    /// `snapshots-on-disk`: how a snapshot file enters the kernel), after
    /// `token`, into `out`, which has room for them; it moves as a send's.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn fetching(
        ip: [u8; 4],
        port: u16,
        token: u64,
        size: usize,
        out: Vec<u8>,
    ) -> Result<Self, Transfer> {
        let way = Way::In { size, bytes: out };
        Self::open(ip, port, token.to_le_bytes().to_vec(), way)
    }

    /// A socket for a transfer to `port` at `ip` that first sends `token`
    /// (a request's, which the host checks before it sends or keeps a
    /// byte).
    fn open(ip: [u8; 4], port: u16, token: Vec<u8>, way: Way) -> Result<Self, Transfer> {
        use rhizo_net::{Family, Type};
        let socket =
            with_net(|net| net.socket(Family::Inet, Type::Stream)).map_err(Transfer::Net)?;
        Ok(Self {
            socket,
            to: rhizo_net::Addr::Inet { ip, port },
            token,
            told: 0,
            connected: false,
            last: now_ns(),
            moving: 0,
            way,
        })
    }

    /// Lets go of it before its end: its connection is reset, so that it
    /// holds no memory whatever the host does with its end.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn cut(self) {
        with_net(|net| net.abort(self.socket));
    }

    /// Its bytes: those that came, or those it was to send.
    pub fn bytes(self) -> Vec<u8> {
        match self.way {
            Way::In { bytes, .. } | Way::Out { bytes, .. } | Way::Ask { answer: bytes, .. } => {
                bytes
            }
            Way::File { .. } => Vec::new(),
        }
    }

    /// How many of its bytes left at most (a send's).
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn sent(&self) -> usize {
        match self.way {
            Way::Out { sent, .. } => sent,
            _ => 0,
        }
    }
}

/// Which way a [`Stream`]'s bytes go.
enum Way {
    /// `bytes` out, then the host's close awaited.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    Out {
        bytes: Vec<u8>,
        sent: usize,
        shut: bool,
    },
    /// The file of a save out, as [`Out`](Self::Out).
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    File { shut: bool },
    /// `size` bytes in.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    In { size: usize, bytes: Vec<u8> },
    /// After the token (the request), the sending side shut and the
    /// answer read until the host closes.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    Ask { shut: bool, answer: Vec<u8> },
}

/// The end of a send, every byte given to the socket of `h`: `None` when the
/// host, having read everything, closes.
fn ended(net: &mut Net, h: rhizo_net::Handle, shut: &mut bool) -> Result<Option<usize>, Transfer> {
    use rhizo_net::{Error, Shutdown};
    if !*shut {
        *shut = true;
        net.shutdown(h, Shutdown::Write).map_err(Transfer::Net)?;
        return Ok(Some(TRANSFER_STEP)); // as long again to end
    }
    match net.recv(h, 1, false, &mut |_| true) {
        Ok(r) if r.len == 0 => Ok(None),
        Ok(_) | Err(Error::Again) => Ok(Some(0)),
        Err(e) => Err(Transfer::Net(e)),
    }
}

impl Way {
    /// Moves what it can: `None` once done, else how many bytes moved.
    fn step(
        &mut self,
        net: &mut Net,
        h: rhizo_net::Handle,
        from: &mut Option<(&mut saves::Saved, Option<&Snapshot>)>,
    ) -> Result<Option<usize>, Transfer> {
        use rhizo_net::{Error, Received, Shutdown};
        let read = |r: Result<Received, Error>, at_end| match r {
            Ok(r) if r.len == 0 => at_end,
            Ok(r) => Ok(Some(r.len)),
            Err(Error::Again) => Ok(Some(0)),
            Err(e) => Err(Transfer::Net(e)),
        };
        match self {
            Way::Out { bytes, sent, shut } => {
                if *sent < bytes.len() {
                    return match net.send(h, &bytes[*sent..], None) {
                        Ok(n) => {
                            *sent += n;
                            Ok(Some(n))
                        }
                        Err(Error::Again) => Ok(Some(0)),
                        Err(e) => Err(Transfer::Net(e)),
                    };
                }
                ended(net, h, shut)
            }
            Way::File { shut } => {
                let (saved, theirs) = from.as_mut().ok_or(Transfer::Changed)?;
                if saved.sent() == saved.len() {
                    return ended(net, h, shut);
                }
                let mut failed = None;
                let sent = saved.send(*theirs, &mut |b| match b.is_empty() {
                    true => 0,
                    false => net.send(h, b, None).unwrap_or_else(|e| {
                        failed = (e != Error::Again).then_some(e);
                        0
                    }),
                });
                match failed {
                    Some(e) => Err(Transfer::Net(e)),
                    None => sent.map(Some).map_err(|_| Transfer::Changed),
                }
            }
            Way::In { size, bytes } => {
                if bytes.len() == *size {
                    return Ok(None);
                }
                let left = *size - bytes.len();
                let r = net.recv(h, left, false, &mut |b| {
                    bytes.extend_from_slice(b);
                    true
                });
                read(r, Err(Transfer::Short))
            }
            Way::Ask { shut, answer } => {
                if !*shut {
                    *shut = true;
                    net.shutdown(h, Shutdown::Write).map_err(Transfer::Net)?;
                }
                let r = net.recv(h, 4096, false, &mut |b| {
                    answer.extend_from_slice(b);
                    true
                });
                read(r, Ok(None))
            }
        }
    }
}
