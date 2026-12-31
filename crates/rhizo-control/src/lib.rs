//! The control protocol between the host and a control kernel (spec
//! `control-plane`, design D2 of `add-control-plane`): the host asks the
//! kernel to run, list, suspend, resume, fork and kill cells, to freeze
//! them into templates, to save and load snapshots as bytes (change
//! `snapshots-on-disk`), to place and move cells in the cell tree and to
//! publish templates, and to grant, list and revoke handles (version 4,
//! design D14 and D21 of `add-cell-hierarchy`), and to list and answer
//! the adds of modules waiting for the operator (version 5, design D2 of
//! `add-cell-modules`), and to load, list and unload modules (version 6,
//! design D4); the kernel answers each request with its outcome
//! and the time it took.
//!
//! Both directions carry the same frames on one byte stream, which may also
//! carry plain text (the kernel's console, on a serial line it shares):
//!
//! ```text
//! 0x01 'Z' version kind id:u32 length:u32 payload[length]
//! ```
//!
//! Numbers are little endian. Text never holds the byte 0x01, so a
//! [`Decoder`] tells frames from text, and finds the next frame after a
//! malformed one. A request's identifier comes back in its reply, and in
//! the output events of an `output` request. Everything read is checked:
//! decoding never panics and never allocates more than the bytes it was
//! given (design D3 of `add-control-plane`: this is an attack surface).
//!
//! The kernel speaks [`VERSION`] only. The host speaks it and [`PREVIOUS`]
//! (design D20 of `add-cell-hierarchy`), so a newer `rhizo` still drives a
//! VM booted before an upgrade: [`Request::encode_as`] writes a request in
//! either, and decoding follows the version of the frame.
//!
//! The kernel also sends the host audit records, unasked, with identifier
//! 0 ([`Message::Audit`], design D18 of `add-cell-hierarchy`); [`audit`]
//! has the records and the ring that keeps them until they leave.
//!
//! A cell speaks to the kernel in the same frames, one per message on its
//! kernel endpoint, with requests of its own ([`cell`], design D10 of
//! `add-cell-hierarchy`).

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod audit;
pub mod cell;
pub mod part;

use alloc::boxed::Box;
use alloc::vec::Vec;

/// The protocol's version, in every frame (2: standard input, design D2 of
/// `add-interactive-chat`; 3: templates, save and load, design D2 of
/// `snapshots-on-disk`; 4: the cell tree, design D14 of
/// `add-cell-hierarchy`; 5: approvals of modules, design D2 of
/// `add-cell-modules`, and a CPU set on `reparent`, design D17 of
/// `add-cell-hierarchy`; 6: accelerators, design D10 of
/// `add-accelerators`, and the module table the host loads, a cell's
/// module policy at `run`, design D4 of `add-cell-modules`, and builder
/// cells: a flag at the end of `run`, the floor's `index` rules, and the
/// lockfiles cells ask for modules with, design D5; and a CPU profile in
/// the same byte at the end of `run`, design D6 of `add-cpu-profile`; 7:
/// tracked and diff saves, design D5 of `diff-save`; 8: lists in parts,
/// design D1 of `list-in-parts`; 9: `unwatch`, design D1 of
/// `end-watches`; 10: signals from the host, the signal that ended a
/// cell, design D9 of `add-signals`; 11: the key of the accelerator
/// broker, design D2 of `authenticate-broker-link`; 12: all that an
/// approval grants, and its answer naming it, design D1 and D2 of
/// `show-whole-approvals`; 13: a rule that opens the deny floor for the cells
/// that hold it, design D6 of `floor-openings-per-cell`; 14: the save right
/// of a scope, design D5 of `record-saves-in-the-kernel`, and the rights of a
/// binding, design D3 of `bind-states-the-rights`; 15: connections to
/// published ports, design D4 of `publish-ports`; 16: volumes, design D9 of
/// `add-volumes`; 17: what each cell uses, design D3 of `show-cell-usage`;
/// 18: volumes that grow, design D2 and D4 of `grow-volumes`; 19: images that
/// stay loaded, design D7 of `add-images`, and budgets in `run`, design D7 of
/// `add-budgets-v2`; 20: the files of a cell, read by the host, design D8 of
/// `add-web-chat`).
pub const VERSION: u8 = 20;
/// The version before, which the host still speaks (design D20 of
/// `add-cell-hierarchy`).
pub const PREVIOUS: u8 = 19;
/// The bytes every frame starts with.
pub const MAGIC: [u8; 2] = [0x01, b'Z'];
/// Bytes of a frame before its payload.
pub const HEADER_LEN: usize = 12;
/// Largest payload a frame may carry.
pub const MAX_PAYLOAD: usize = 1 << 20;
/// Most bytes one [`Message::Output`] carries: what fits [`MAX_PAYLOAD`]
/// after its cell and length.
pub const MAX_OUTPUT: usize = MAX_PAYLOAD - 8;
/// Most bytes one `input` request may carry: what a cell's standard input
/// holds (a pipe of 64 KiB), so an accepted request always fits an empty
/// one.
pub const MAX_INPUT: usize = 64 << 10;
/// Most bytes one `read-file` request gets.
pub const MAX_READ: usize = 64 << 10;
/// Most data one [`Piece`] of a published connection carries.
pub const MAX_PIECE: usize = 16 << 10;
/// The virtio-vsock port a control kernel listens on (change
/// `control-over-vsock`): the host connects there, and the stream carries
/// the same frames as the serial line, without console text.
pub const VSOCK_PORT: u32 = 1024;
/// The console line, on the serial line before the hello, that gives the
/// host the secret every vsock connection presents before its frames
/// (change `authenticate-control-channel`): this prefix, then the
/// [`SECRET_LEN`] bytes in lowercase hex.
pub const SECRET_LINE: &str = "vsock: secret ";
/// Bytes of that secret.
pub const SECRET_LEN: usize = 32;

/// Bytes of a connection to a published port, one way, and how far the
/// other way got (change `publish-ports`, design D4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// Bytes its sender has handed on of what came the other way, since the
    /// connection opened, wrapping.
    pub taken: u32,
    pub end: End,
    /// At most [`MAX_PIECE`] bytes.
    pub data: Vec<u8>,
}

/// What follows the data of a [`Piece`] in its direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// More may.
    Open,
    /// Nothing: all was sent.
    Shut,
    /// Nothing either way: the connection was cut short.
    Reset,
}

impl Piece {
    fn write(&self, w: &mut Writer) {
        w.u32(self.taken).u8(self.end as u8).bytes(&self.data);
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let piece = Self {
            taken: r.u32()?,
            end: match r.u8()? {
                0 => End::Open,
                1 => End::Shut,
                2 => End::Reset,
                _ => return Err(Error::Malformed),
            },
            data: r.bytes()?,
        };
        if piece.data.len() > MAX_PIECE {
            return Err(Error::Malformed);
        }
        Ok(piece)
    }
}

/// Frame kinds of requests, host to kernel.
mod kind {
    pub const RUN: u8 = 0x01;
    pub const LIST: u8 = 0x02;
    pub const SUSPEND: u8 = 0x03;
    pub const RESUME: u8 = 0x04;
    pub const FORK: u8 = 0x05;
    pub const KILL: u8 = 0x06;
    pub const OUTPUT: u8 = 0x07;
    pub const WRITE_FILE: u8 = 0x08;
    pub const STATS: u8 = 0x09;
    pub const SHUTDOWN: u8 = 0x0a;
    pub const INPUT: u8 = 0x0b;
    pub const CLOSE_INPUT: u8 = 0x0c;
    pub const FREEZE: u8 = 0x0d;
    pub const SAVE: u8 = 0x0e;
    pub const LOAD: u8 = 0x0f;
    pub const REPARENT: u8 = 0x10;
    pub const POLICY: u8 = 0x11;
    pub const LIMITS: u8 = 0x12;
    pub const SCOPED: u8 = 0x13;
    pub const FLOOR: u8 = 0x14;
    pub const PUBLISH: u8 = 0x15;
    pub const WITHDRAW: u8 = 0x16;
    pub const GRANT: u8 = 0x17;
    pub const REVOKE: u8 = 0x18;
    pub const GRANTS: u8 = 0x19;
    pub const APPROVALS: u8 = 0x1a;
    pub const ANSWER: u8 = 0x1b;
    pub const ACCEL: u8 = 0x1c;
    pub const ACCELS: u8 = 0x1d;
    pub const LOAD_MODULE: u8 = 0x1e;
    pub const MODULES: u8 = 0x1f;
    pub const UNLOAD_MODULE: u8 = 0x20;
    pub const MODULE_REQUESTS: u8 = 0x21;
    pub const FROM: u8 = 0x22;
    pub const UNWATCH: u8 = 0x23;
    pub const CONNECT: u8 = 0x24;
    pub const BYTES: u8 = 0x25;
    // 0x26 to 0x2a: a cell's requests.
    pub const VOLUMES: u8 = 0x2b;
    pub const VOLUME_CREATE: u8 = 0x2c;
    pub const VOLUME_REMOVE: u8 = 0x2d;
    pub const USAGE: u8 = 0x2e;
    pub const VOLUME_GROW: u8 = 0x2f;
    pub const LOAD_IMAGE: u8 = 0x30;
    pub const FILES: u8 = 0x31;
    pub const READ_FILE: u8 = 0x32;
    // Kernel to host.
    pub const HELLO: u8 = 0x80;
    pub const DONE: u8 = 0x81;
    pub const FAILED: u8 = 0x82;
    pub const OUTPUT_DATA: u8 = 0x83;
    pub const ENDED: u8 = 0x84;
    pub const AUDIT: u8 = 0x85;
    pub const BYTES_BACK: u8 = 0x86;
}

/// Why a frame or a request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The payload does not decode as its kind says.
    Malformed,
    /// The frame has another protocol version.
    Version,
    /// The payload is larger than [`MAX_PAYLOAD`], or memory cannot hold it.
    TooLarge,
    /// No request or message has this kind.
    UnknownKind,
    /// No cell has this identifier.
    NoCell,
    /// The cell is not running.
    NotRunning,
    /// The cell is not suspended.
    NotSuspended,
    /// The bytes are not a snapshot this kernel can load (the message says
    /// why).
    BadSnapshot,
    /// No executable or file set has this name.
    NoImage,
    /// Memory cannot hold what the request needs.
    NoMemory,
    /// The kernel could not do it (the message says why).
    Failed,
    /// The requester has no authority over the cell, or a scoped request
    /// reaches outside its subtree or widens (version 4).
    Denied,
    /// A tree request the kernel cannot apply: a bad label, rule, limit or
    /// placement (version 4; the message says why).
    Invalid,
    /// A diff save names an export id other than the cell's last tracked
    /// save (version 7, design D2 of `diff-save`).
    NotTracked,
    /// The program that listens on a `connect`'s port has its queue full:
    /// asked again, it may take the connection (version 15).
    Full,
}

impl Error {
    fn code(self) -> u8 {
        match self {
            Error::Malformed => 1,
            Error::Version => 2,
            Error::TooLarge => 3,
            Error::UnknownKind => 4,
            Error::NoCell => 5,
            Error::NotRunning => 6,
            Error::NotSuspended => 7,
            Error::NoImage => 8,
            Error::NoMemory => 9,
            Error::Failed => 10,
            Error::BadSnapshot => 11,
            Error::Denied => 12,
            Error::Invalid => 13,
            Error::NotTracked => 14,
            Error::Full => 15,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Error::Malformed,
            2 => Error::Version,
            3 => Error::TooLarge,
            4 => Error::UnknownKind,
            5 => Error::NoCell,
            6 => Error::NotRunning,
            7 => Error::NotSuspended,
            8 => Error::NoImage,
            9 => Error::NoMemory,
            10 => Error::Failed,
            11 => Error::BadSnapshot,
            12 => Error::Denied,
            13 => Error::Invalid,
            14 => Error::NotTracked,
            15 => Error::Full,
            _ => return None,
        })
    }

    /// A short description.
    pub fn as_str(self) -> &'static str {
        match self {
            Error::Malformed => "malformed request",
            Error::Version => "unsupported protocol version",
            Error::TooLarge => "request too large",
            Error::UnknownKind => "unknown request",
            Error::NoCell => "no such cell",
            Error::NotRunning => "the cell is not running",
            Error::NotSuspended => "the cell is not suspended",
            Error::NoImage => "no such executable or file set",
            Error::NoMemory => "not enough memory",
            Error::Failed => "failed",
            Error::BadSnapshot => "not a snapshot this kernel can load",
            Error::Denied => "not allowed",
            Error::Invalid => "invalid tree request",
            Error::NotTracked => "not the cell's last tracked save",
            Error::Full => "too many wait to be accepted",
        }
    }
}

/// One frame: its protocol version, kind, request identifier and payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub version: u8,
    pub kind: u8,
    pub id: u32,
    pub payload: Vec<u8>,
}

/// The bytes of a frame of the current version.
pub fn encode_frame(kind: u8, id: u32, payload: &[u8]) -> Vec<u8> {
    encode_frame_as(VERSION, kind, id, payload)
}

/// The bytes of a frame of `version` (a relay keeps the version it read).
pub fn encode_frame_as(version: u8, kind: u8, id: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&MAGIC);
    out.push(version);
    out.push(kind);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// What a [`Decoder`] found in the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// A byte of text between frames.
    Text(u8),
    /// A whole frame.
    Frame(Frame),
    /// A frame that cannot be read, with its identifier when its header
    /// had one.
    Bad { id: u32, error: Error },
}

impl Item {
    /// Whether it is a frame with bytes of a connection, for the kernel.
    pub fn is_bytes(&self) -> bool {
        matches!(self, Self::Frame(f) if f.kind == kind::BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Text,
    Header,
    Payload {
        version: u8,
        kind: u8,
        id: u32,
        len: usize,
    },
    Skip {
        left: usize,
    },
}

/// Splits a byte stream into text and frames, one byte at a time. The
/// kernel's takes frames of [`VERSION`] only; the host's
/// ([`Decoder::any_version`]) takes every version, so that it reads the
/// hello and refusals of any kernel, and leaves the rest to
/// [`Message::decode`].
#[derive(Debug)]
pub struct Decoder {
    any_version: bool,
    state: Phase,
    header: [u8; HEADER_LEN],
    have: usize,
    payload: Vec<u8>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub const fn new() -> Self {
        Self {
            any_version: false,
            state: Phase::Text,
            header: [0; HEADER_LEN],
            have: 0,
            payload: Vec::new(),
        }
    }

    /// A decoder that takes frames of every version (the host's).
    pub const fn any_version() -> Self {
        Self {
            any_version: true,
            state: Phase::Text,
            header: [0; HEADER_LEN],
            have: 0,
            payload: Vec::new(),
        }
    }

    /// Whether the decoder is inside a frame (more bytes are due).
    pub fn in_frame(&self) -> bool {
        self.state != Phase::Text
    }

    /// Whether the decoder is inside a `bytes` request with data, past its
    /// header: it may wait there, where any other request may not. One
    /// without data makes room for the other way.
    pub fn in_bytes(&self) -> bool {
        matches!(self.state, Phase::Payload { kind, len, .. }
            if kind == kind::BYTES && len > Request::EMPTY_BYTES)
    }

    /// Takes the next byte of the stream.
    pub fn push(&mut self, byte: u8) -> Option<Item> {
        match self.state {
            Phase::Text if byte == MAGIC[0] => {
                self.header[0] = byte;
                self.have = 1;
                self.state = Phase::Header;
                None
            }
            Phase::Text => Some(Item::Text(byte)),
            Phase::Header => {
                if self.have == 1 && byte != MAGIC[1] {
                    // A stray 0x01: what follows it is text again.
                    self.state = Phase::Text;
                    return self.push(byte);
                }
                self.header[self.have] = byte;
                self.have += 1;
                if self.have < HEADER_LEN {
                    return None;
                }
                let h = &self.header;
                let id = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
                let len = u32::from_le_bytes([h[8], h[9], h[10], h[11]]) as usize;
                let (version, kind) = (h[2], h[3]);
                self.state = Phase::Text;
                if len > MAX_PAYLOAD {
                    // Its length cannot be trusted: look for the next frame.
                    return Some(Item::Bad {
                        id,
                        error: Error::TooLarge,
                    });
                }
                let error = if version != VERSION && !self.any_version {
                    Error::Version
                } else {
                    self.payload = Vec::new();
                    if self.payload.try_reserve_exact(len).is_ok() {
                        if len == 0 {
                            return Some(self.frame(version, kind, id));
                        }
                        self.state = Phase::Payload {
                            version,
                            kind,
                            id,
                            len,
                        };
                        return None;
                    }
                    Error::TooLarge
                };
                if len > 0 {
                    self.state = Phase::Skip { left: len };
                }
                Some(Item::Bad { id, error })
            }
            Phase::Payload {
                version,
                kind,
                id,
                len,
            } => {
                self.payload.push(byte);
                if self.payload.len() < len {
                    return None;
                }
                self.state = Phase::Text;
                Some(self.frame(version, kind, id))
            }
            Phase::Skip { left } => {
                self.state = if left > 1 {
                    Phase::Skip { left: left - 1 }
                } else {
                    Phase::Text
                };
                None
            }
        }
    }

    fn frame(&mut self, version: u8, kind: u8, id: u32) -> Item {
        Item::Frame(Frame {
            version,
            kind,
            id,
            payload: core::mem::take(&mut self.payload),
        })
    }
}

/// Appends little-endian fields to a payload.
#[derive(Debug, Default)]
pub struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn raw(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
    fn host(&mut self, h: &Host) -> &mut Self {
        self.u32(u32::from_be_bytes(h.ip));
        self.0.extend_from_slice(&h.port.to_le_bytes());
        self.u64(h.token)
    }
    fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
        self
    }
    fn list<T>(&mut self, items: &[T], mut each: impl FnMut(&mut Self, &T)) -> &mut Self {
        self.u32(items.len() as u32);
        for item in items {
            each(self, item);
        }
        self
    }
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn limits(&mut self, l: &Limits) -> &mut Self {
        self.u64(l.memory).u64(l.cpu_ns).u32(l.sockets).u32(l.cells)
    }
    fn budgets(&mut self, b: &Budgets) -> &mut Self {
        let (mut set, mut conns, mut bps) = (0, 0, 0);
        if let Some(net) = b.net {
            set |= budget_bits::NET;
            let net = net.unwrap_or(NetBudget::NONE);
            (conns, bps) = (net.conns, net.bps);
        }
        let (mut action, mut ns) = (0, 0);
        if let Some(deadline) = b.deadline {
            set |= budget_bits::DEADLINE;
            if let Some((left, on)) = deadline {
                (action, ns) = (on as u8, left);
            }
        }
        self.u8(set).u8(action).u16(0).u32(conns).u64(bps).u64(ns)
    }
    fn accel_budget(&mut self, b: &AccelBudget) -> &mut Self {
        self.u64(b.mem).u64(b.kv_host).u32(b.time).u32(b.sessions)
    }
    fn volume_shape(&mut self, s: &VolumeShape) -> &mut Self {
        self.u32(s.blocks).u32(s.files).u32(s.cache)
    }
    fn accel_grants(&mut self, grants: &[AccelGrant]) -> &mut Self {
        self.list(grants, |w, a| {
            w.bytes(&a.accel).u16(a.rights).bytes(&a.label);
            w.accel_budget(&a.budget);
        })
    }
    fn egress(&mut self, e: &Egress) -> &mut Self {
        match e {
            Egress::None => self.u8(0),
            Egress::Rules(rules) => self.u8(1).rules(rules),
            Egress::Full => self.u8(2),
        }
    }
    fn rules(&mut self, rules: &[Rule]) -> &mut Self {
        self.list(rules, |w, r| {
            w.u8(r.proto as u8 | if r.opens { OPENS } else { 0 });
            w.0.extend_from_slice(&r.addr);
            w.u8(r.prefix).u16(r.lo).u16(r.hi);
        })
    }
    fn ceiling(&mut self, c: &Option<Egress>) -> &mut Self {
        match c {
            None => self.u8(0),
            Some(e) => self.u8(1).egress(e),
        }
    }
    /// A placement: one byte 0 for the default (most cells, so that a
    /// `run` costs two bytes more than in version 3, where bytes are slow:
    /// the serial line), else 1 and its fields.
    fn placement(&mut self, p: &Placement) -> &mut Self {
        if p.is_root() {
            return self.u8(0);
        }
        self.u8(1).u32(p.parent).bytes(&p.label).u8(0); // mode: reserved
        self.limits(&p.limits)
            .egress(&p.egress)
            .ceiling(&p.ceiling)
            .u8(p.on_parent_end as u8)
            .u64(p.cpus)
            .u16(p.cpu_weight)
            .u32(p.cpu_max)
    }
}

/// Reads the fields of a payload, every read checked: of [`VERSION`], or
/// of the version before.
struct Reader<'a>(&'a [u8], bool);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.0.len() < n {
            return Err(Error::Malformed);
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, Error> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        let mut b = [0; 8];
        b.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(b))
    }
    fn bytes(&mut self) -> Result<Vec<u8>, Error> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    fn digest(&mut self) -> Result<[u8; 32], Error> {
        self.take(32)?.try_into().map_err(|_| Error::Malformed)
    }
    fn host(&mut self) -> Result<Host, Error> {
        let ip = self.u32()?.to_be_bytes();
        let b = self.take(2)?;
        Ok(Host {
            ip,
            port: u16::from_le_bytes([b[0], b[1]]),
            token: self.u64()?,
        })
    }
    fn u16(&mut self) -> Result<u16, Error> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn limits(&mut self) -> Result<Limits, Error> {
        Ok(Limits {
            memory: self.u64()?,
            cpu_ns: self.u64()?,
            sockets: self.u32()?,
            cells: self.u32()?,
        })
    }
    fn budgets(&mut self) -> Result<Budgets, Error> {
        let (set, action, pad) = (self.u8()?, self.u8()?, self.u16()?);
        let (conns, bps, ns) = (self.u32()?, self.u64()?, self.u64()?);
        let (net, deadline) = (
            set & budget_bits::NET != 0,
            set & budget_bits::DEADLINE != 0,
        );
        let on = match action {
            0 => None,
            1 => Some(OnDeadline::Suspend),
            2 => Some(OnDeadline::Kill),
            _ => return Err(Error::Malformed),
        };
        // Unknown bits, padding, nothing set (absent is its encoding), a
        // time without an action, and fields of a part not set.
        if set & !(budget_bits::NET | budget_bits::DEADLINE) != 0
            || pad != 0
            || set == 0
            || on.is_none() && ns != 0
            || !net && (conns, bps) != (0, 0)
            || !deadline && (action, ns) != (0, 0)
        {
            return Err(Error::Malformed);
        }
        let budget = NetBudget { bps, conns };
        Ok(Budgets {
            net: net.then_some((budget != NetBudget::NONE).then_some(budget)),
            deadline: deadline.then_some(on.map(|on| (ns, on))),
        })
    }
    fn accel_budget(&mut self) -> Result<AccelBudget, Error> {
        Ok(AccelBudget {
            mem: self.u64()?,
            kv_host: self.u64()?,
            time: self.u32()?,
            sessions: self.u32()?,
        })
    }
    fn volume_shape(&mut self) -> Result<VolumeShape, Error> {
        Ok(VolumeShape {
            blocks: self.u32()?,
            files: self.u32()?,
            cache: self.u32()?,
        })
    }
    /// A list about volumes (version 16), which is written only when it
    /// holds some.
    fn volumes<T>(
        &mut self,
        each: impl FnMut(&mut Self) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        match self.list(each)? {
            some if !some.is_empty() => Ok(some),
            _ => Err(Error::Malformed),
        }
    }
    fn accel_grants(&mut self) -> Result<Vec<AccelGrant>, Error> {
        self.list(|r| {
            let grant = AccelGrant {
                accel: r.bytes()?,
                rights: r.u16()?,
                label: r.bytes()?,
                budget: r.accel_budget()?,
            };
            if grant.rights & !rights::ACCEL != 0 {
                return Err(Error::Malformed); // unknown rights
            }
            Ok(grant)
        })
    }
    /// An egress policy none of whose rules opens the deny floor: a
    /// ceiling, a module's, what a cell asks for.
    fn egress(&mut self) -> Result<Egress, Error> {
        self.policy(false)
    }
    /// A cell's egress policy, which may open the deny floor (version 13).
    fn opening(&mut self) -> Result<Egress, Error> {
        self.policy(true)
    }
    fn policy(&mut self, may_open: bool) -> Result<Egress, Error> {
        Ok(match self.u8()? {
            0 => Egress::None,
            1 => Egress::Rules(self.rules(may_open)?),
            2 => Egress::Full,
            _ => return Err(Error::Malformed),
        })
    }
    fn rules(&mut self, may_open: bool) -> Result<Vec<Rule>, Error> {
        self.list(|r| {
            let byte = r.u8()?;
            let opens = byte & OPENS != 0;
            if opens && !may_open {
                return Err(Error::Malformed);
            }
            let proto = match byte & !OPENS {
                0 => Proto::Tcp,
                1 => Proto::Udp,
                2 => Proto::Any,
                _ => return Err(Error::Malformed),
            };
            let mut addr = [0; 4];
            addr.copy_from_slice(r.take(4)?);
            Ok(Rule {
                proto,
                addr,
                prefix: r.u8()?,
                lo: r.u16()?,
                hi: r.u16()?,
                opens,
            })
        })
    }
    fn ceiling(&mut self) -> Result<Option<Egress>, Error> {
        Ok(if self.flag()? {
            Some(self.egress()?)
        } else {
            None
        })
    }
    fn placement(&mut self) -> Result<Placement, Error> {
        if !self.flag()? {
            return Ok(Placement::root());
        }
        let parent = self.u32()?;
        let label = self.bytes()?;
        if self.u8()? != 0 {
            return Err(Error::Malformed); // only `reserved` exists
        }
        Ok(Placement {
            parent,
            label,
            limits: self.limits()?,
            egress: self.opening()?,
            ceiling: self.ceiling()?,
            on_parent_end: match self.u8()? {
                0 => OnParentEnd::Cascade,
                1 => OnParentEnd::Promote,
                _ => return Err(Error::Malformed),
            },
            cpus: self.u64()?,
            cpu_weight: self.u16()?,
            cpu_max: self.u32()?,
        })
    }
    fn flag(&mut self) -> Result<bool, Error> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Malformed),
        }
    }
    /// A list: its count is bounded by the bytes left (every item takes at
    /// least one), so a forged count allocates nothing.
    fn list<T>(
        &mut self,
        mut each: impl FnMut(&mut Self) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        let n = self.u32()? as usize;
        if n > self.0.len() {
            return Err(Error::Malformed);
        }
        let mut out = Vec::new();
        for _ in 0..n {
            out.push(each(self)?);
        }
        Ok(out)
    }
    fn end(self) -> Result<(), Error> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Error::Malformed)
        }
    }
}

/// What a cell may use (version 4): memory in bytes, CPU time in
/// nanoseconds, sockets, and descendants; `u64::MAX` or `u32::MAX` is no
/// limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub memory: u64,
    pub cpu_ns: u64,
    pub sockets: u32,
    pub cells: u32,
}

impl Limits {
    /// No limit on anything: for a root, what the kernel's quotas allow.
    pub const NONE: Self = Self {
        memory: u64::MAX,
        cpu_ns: u64::MAX,
        sockets: u32::MAX,
        cells: u32::MAX,
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::NONE
    }
}

/// A cell's own network budget on the card (version 6, design D1 of
/// `add-budgets-v2`): bytes per second in each direction and connections
/// open; `u64::MAX` or `u32::MAX` is no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetBudget {
    pub bps: u64,
    pub conns: u32,
}

impl NetBudget {
    /// No limit: as a cell's own budget, the same as none (it shares its
    /// owner's), and written as none.
    pub const NONE: Self = Self {
        bps: u64::MAX,
        conns: u32::MAX,
    };
}

/// What a cell's deadline does to its subtree when it expires (version 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDeadline {
    Suspend = 1,
    Kill = 2,
}

/// Changes to a cell's own network budget and deadline on a `limits`
/// request (version 6, design D7 of `add-budgets-v2`). `None`: unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Budgets {
    /// `Some(None)`: no budget of its own (it shares its owner's).
    pub net: Option<Option<NetBudget>>,
    /// `Some(None)`: no deadline; `Some(Some((ns from now, action)))`
    /// counted in live time.
    pub deadline: Option<Option<(u64, OnDeadline)>>,
}

impl Budgets {
    /// Nothing changed: the `limits` request has no record.
    pub const NONE: Self = Self {
        net: None,
        deadline: None,
    };
}

/// The bits of the `set` byte of a [`Budgets`] record.
mod budget_bits {
    pub const NET: u8 = 1;
    pub const DEADLINE: u8 = 2;
}

/// The protocol an egress rule allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proto {
    Tcp = 0,
    Udp = 1,
    Any = 2,
}

/// One egress rule (design D7 of `add-cell-hierarchy`): a protocol, an
/// IPv4 network and an inclusive range of ports. Decoding checks only its
/// shape; the kernel refuses, with the reason, a prefix over 32 or an
/// empty range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub proto: Proto,
    pub addr: [u8; 4],
    pub prefix: u8,
    pub lo: u16,
    pub hi: u16,
    /// It opens the deny floor for the cells whose policy holds it
    /// (version 13): the host's to say, for one TCP endpoint, in a
    /// placement or a `policy`.
    pub opens: bool,
}

/// [`Rule::opens`], in the byte of a rule's protocol.
const OPENS: u8 = 0x80;

/// An egress policy: nothing outside the cell, some rules, or everything
/// the deny floor leaves. `model` is a name `rhizo` gives rules: the model
/// endpoint as the guest reaches it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Egress {
    #[default]
    None,
    Rules(Vec<Rule>),
    Full,
}

/// What happens to a cell when its parent ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnParentEnd {
    #[default]
    Cascade = 0,
    Promote = 1,
}

/// Where a cell the host makes goes in the tree, and what it may do
/// (version 4, design D14 of `add-cell-hierarchy`), for `run`, `load` and
/// the fork of a template. The default is a root with egress `none`,
/// limited by the kernel's quotas only, as version 3 made every cell.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Placement {
    /// Its parent (0: a root, the host's).
    pub parent: u32,
    /// Its label, `[A-Za-z0-9._-]`, empty for none.
    pub label: Vec<u8>,
    /// Its limits, reserved in full from its parent's budget.
    pub limits: Limits,
    pub egress: Egress,
    /// Its exposure ceiling; `None` takes the egress policy.
    pub ceiling: Option<Egress>,
    pub on_parent_end: OnParentEnd,
    /// An exclusive set of CPUs, one bit each (roots only; 0: none).
    pub cpus: u64,
    /// CPU weight among its siblings (0: the default, 100).
    pub cpu_weight: u16,
    /// CPU cap of its subtree in thousandths of a CPU (`u32::MAX`: none).
    pub cpu_max: u32,
}

impl Placement {
    /// The default placement: a root as version 3 made them.
    pub fn root() -> Self {
        Self {
            cpu_max: u32::MAX,
            ..Self::default()
        }
    }

    /// Whether it is [`Placement::root`] (one byte on the wire).
    pub fn is_root(&self) -> bool {
        *self == Self::root()
    }
}

/// The rights a handle holds (design D9 of `add-cell-hierarchy`), one bit
/// each, as the kernel's grant table numbers them. A cell handle holds
/// some of [`rights::CELL`], a channel endpoint some of
/// [`rights::CHANNEL`]; decoding refuses any other bit.
pub mod rights {
    /// Cell: its state changes and output.
    pub const OBSERVE: u16 = 1;
    /// Cell: write its standard input.
    pub const INPUT: u16 = 1 << 1;
    /// Cell: open a channel to it.
    pub const MESSAGE: u16 = 1 << 2;
    /// Cell: the operations of an ancestor (design D2).
    pub const CONTROL: u16 = 1 << 3;
    /// Channel endpoint: send messages.
    pub const SEND: u16 = 1 << 4;
    /// Channel endpoint: receive messages.
    pub const RECEIVE: u16 = 1 << 5;
    /// Channel endpoint: move handles with messages.
    pub const CARRY: u16 = 1 << 6;
    /// Cell: send it signals (version 6, change `add-signals`).
    pub const SIGNAL: u16 = 1 << 12;
    /// Every right of a cell handle.
    pub const CELL: u16 = OBSERVE | INPUT | MESSAGE | CONTROL | SIGNAL;
    /// Every right of a channel endpoint.
    pub const CHANNEL: u16 = SEND | RECEIVE | CARRY;
    /// Accelerator: open model sessions (version 6).
    pub const INFER: u16 = 1 << 7;
    /// Accelerator: open compute sessions.
    pub const COMPUTE: u16 = 1 << 8;
    /// Accelerator: read its use by the holder's subtree.
    pub const STATS: u16 = 1 << 9;
    /// Every right of an accelerator handle.
    pub const ACCEL: u16 = INFER | COMPUTE | STATS;
    /// Volume: read it (version 16).
    pub const READ: u16 = 1 << 10;
    /// Volume: change it.
    pub const WRITE: u16 = 1 << 11;
    /// Every right of a grant on a volume.
    pub const VOLUME: u16 = READ | WRITE;

    /// Each right by its name for people.
    pub const NAMES: [(&str, u16); 13] = [
        ("observe", OBSERVE),
        ("input", INPUT),
        ("message", MESSAGE),
        ("control", CONTROL),
        ("signal", SIGNAL),
        ("send", SEND),
        ("receive", RECEIVE),
        ("carry", CARRY),
        ("infer", INFER),
        ("compute", COMPUTE),
        ("stats", STATS),
        ("read", READ),
        ("write", WRITE),
    ];

    /// The names of `bits`, with commas; those without one as a number, and
    /// `none` for no right.
    pub fn text(bits: u16) -> alloc::string::String {
        let mut text = alloc::string::String::new();
        let mut unnamed = bits;
        for (name, bit) in NAMES {
            if bits & bit != 0 {
                text += if text.is_empty() { "" } else { "," };
                text += name;
                unnamed &= !bit;
            }
        }
        if unnamed != 0 {
            text += if text.is_empty() { "" } else { "," };
            text += &alloc::format!("{unnamed:#x}");
        }
        if text.is_empty() {
            text += "none";
        }
        text
    }
}

/// The key of the link between the kernel and its accelerator broker
/// (version 11, design D2 of `authenticate-broker-link`). It prints no
/// bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AccelKey(pub [u8; 32]);

impl core::fmt::Debug for AccelKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("AccelKey")
    }
}

/// What an accelerator handle may use, carved from what its accelerator
/// was registered with (version 6, design D5 of `add-accelerators`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AccelBudget {
    /// Bytes of device memory.
    pub mem: u64,
    /// Bytes of KV held in the cell's frames.
    pub kv_host: u64,
    /// Device milliseconds per second.
    pub time: u32,
    /// Sessions open at once.
    pub sessions: u32,
}

/// An accelerator handle a [`Run`] gives its cell before it first runs
/// (version 6): on every model of the accelerator registered as
/// `accel`, as `/run/rhizo/accel/<label>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccelGrant {
    pub accel: Vec<u8>,
    pub rights: u16,
    pub label: Vec<u8>,
    pub budget: AccelBudget,
}

/// One accelerator in a [`Body::Accels`] (version 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccelInfo {
    /// Its number, which [`Held::Accel`] names.
    pub id: u32,
    pub name: Vec<u8>,
    /// The models it serves.
    pub models: u32,
    /// What it was registered with.
    pub budget: AccelBudget,
    /// Its handles the host granted.
    pub held: Vec<AccelUse>,
}

/// A handle the host granted on an accelerator, in an [`AccelInfo`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccelUse {
    pub grant: u32,
    /// Its holder, by the host's identifier.
    pub holder: u32,
    /// The root of the holder's domain, by the host's identifier.
    pub domain: u32,
    /// What it reserves.
    pub budget: AccelBudget,
    /// Its sessions open now, those of its holder's copies among them.
    pub sessions: u32,
}

/// The size of a volume (version 16, design D4 of `add-volumes`). The kernel
/// checks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VolumeShape {
    /// Blocks of 4 KiB its files may span.
    pub blocks: u32,
    /// Files and directories, the root included.
    pub files: u32,
    /// Blocks of its cache.
    pub cache: u32,
}

/// A volume a [`Run`] gives its cell before its first instruction (version
/// 16), labeled with its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeGrant {
    pub name: Vec<u8>,
    /// The directory of the cell it appears at.
    pub at: Vec<u8>,
    /// Whether the cell may also change it.
    pub write: bool,
}

/// A label of a loaded snapshot's volumes, bound to volume `name` of this
/// VM's store (version 16, `load --bind-volume`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeBind {
    pub label: Vec<u8>,
    pub name: Vec<u8>,
    /// Whether the cell may also change it, if the file says that it could.
    pub write: bool,
}

/// One volume in a [`Body::Volumes`] (version 16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    pub name: Vec<u8>,
    pub shape: VolumeShape,
    /// The number that [`Held::Volume`] names it by, while cells hold it.
    pub held: Option<u32>,
    pub room: Option<VolumeRoom>,
}

/// How far a volume can grow, and what is used of it (version 18, design D2
/// of `grow-volumes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeRoom {
    /// The most blocks and files it can ever have.
    pub blocks: u32,
    pub files: u32,
    /// The blocks its files span and how many there are, known while it is
    /// attached.
    pub used: Option<(u32, u32)>,
}

/// What a [`Request::Grant`] gives its holder (version 4): a handle on a
/// cell, or one end of a new channel whose other end goes to another cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grantable {
    /// A handle on this cell (or template).
    Cell(u32),
    /// A new channel between the holder and this cell, each holding one
    /// end with the same rights and label.
    Channel(u32),
    /// A handle on every model of accelerator `accel` (its number, as
    /// [`AccelInfo::id`]) reserving `budget`, as `/run/rhizo/accel/<label>`
    /// (version 6; a reader that predates it refuses the frame).
    Accel { accel: u32, budget: AccelBudget },
    /// Volume `name`, at directory `at` of the holder (version 16).
    Volume { name: Vec<u8>, at: Vec<u8> },
}

impl Grantable {
    /// Every right a grant of it may hold.
    pub fn rights(&self) -> u16 {
        match self {
            Grantable::Cell(_) => rights::CELL,
            Grantable::Channel(_) => rights::CHANNEL,
            Grantable::Accel { .. } => rights::ACCEL,
            Grantable::Volume { .. } => rights::VOLUME,
        }
    }
}

/// What a grant in a [`Body::Grants`] is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// A cell, by the host's identifier (0: one the host cannot name).
    Cell(u32),
    /// An endpoint of a channel: channel `e >> 1`, side `e & 1`.
    Endpoint(u32),
    /// An accelerator, by its number (version 6).
    Accel(u32),
    /// A volume, by its number ([`VolumeInfo::held`], version 16).
    Volume(u32),
}

impl Held {
    fn rights(self) -> u16 {
        match self {
            Held::Cell(_) => rights::CELL,
            Held::Endpoint(_) => rights::CHANNEL,
            Held::Accel(_) => rights::ACCEL,
            Held::Volume(_) => rights::VOLUME,
        }
    }
}

/// One grant of the kernel's table, in a [`Body::Grants`] (version 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantInfo {
    /// Its number, which [`Request::Revoke`] takes.
    pub id: u32,
    /// The cell holding it, by the host's identifier.
    pub holder: u32,
    pub object: Held,
    pub rights: u16,
    /// Its `/run/rhizo` label (empty: a handle received as a message's).
    pub label: Vec<u8>,
    /// Who granted it: a cell by the host's identifier, 0 for the host.
    pub grantor: u32,
    /// The grant it was derived from.
    pub parent: Option<u32>,
}

/// What `run` starts (spec `control-plane`, commands).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// The executable: the name of one the kernel holds, or, with
    /// `digest`, what the cell is listed as.
    pub image: Vec<u8>,
    /// The image it starts from, loaded under this digest (version 19,
    /// [`Request::LoadImage`]): its files are the image's, and the program is
    /// the one `argv` names there. Written after `volumes`, as `budgets` is,
    /// only when given.
    pub digest: Option<[u8; 32]>,
    /// The files the cell starts with: the name of a file set the kernel
    /// holds, or empty for none, as always with `digest`.
    pub files_from: Vec<u8>,
    /// Its arguments, `argv[0]` first.
    pub argv: Vec<Vec<u8>>,
    /// Its environment (`NAME=VALUE`).
    pub envp: Vec<Vec<u8>>,
    /// Files written into its files before it starts: path and contents.
    pub files: Vec<(Vec<u8>, Vec<u8>)>,
    /// Whether its standard input comes from the host ([`Request::Input`]);
    /// without it, reading descriptor 0 gives end of file.
    pub input: bool,
    /// Where it goes in the tree (version 4).
    pub placement: Placement,
    /// Whether its output streams to this request, right after the reply,
    /// as an `output` request would (version 4): no second round trip.
    pub watch: bool,
    /// Accelerator handles it holds from its start (version 6).
    pub accel: Vec<AccelGrant>,
    /// Volumes it holds from its start (version 16), each named once.
    /// Written after `watch`, whose byte says so, only when there are some.
    pub volumes: Vec<VolumeGrant>,
    /// Its network budget and deadline, set before it first runs (version 19).
    pub budgets: Budgets,
    /// Its module policy (version 6, `run --modules`, design D3 of
    /// `add-cell-modules`), with a kernel endpoint to add modules on, both
    /// set before it first runs. Written only when there is one, so a run
    /// without it reads as before. Boxed, as [`TreeInfo::modules`].
    pub modules: Option<alloc::boxed::Box<cell::Modules>>,
    /// A builder cell (version 6, design D5 of `add-cell-modules`): a root
    /// whose network reaches the floor's `index` rules, the package proxy,
    /// which every other cell's floor keeps denied. Written only when set,
    /// after the module policy; never kept in a snapshot.
    pub builder: bool,
    /// What it may learn of the CPU (version 6, design D6 of
    /// `add-cpu-profile`): in the byte of the builder flag, written only
    /// when either is set.
    pub cpu_profile: CpuProfile,
}

/// A cell's CPU profile (change `add-cpu-profile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CpuProfile {
    /// Everything the host has.
    #[default]
    Host,
    /// The host's features within a fixed baseline per architecture.
    Baseline,
}

/// The bits of `run`'s `watch` byte: whether it watches, and whether volumes
/// follow (version 16).
const WATCH: u8 = 1;
const VOLUMES: u8 = 2;
const DIGEST: u8 = 4;
const BUDGETS: u8 = 8;

/// The bits of `run`'s last byte (version 6): the builder flag, then the
/// CPU profile in two bits; the others are zero.
const BUILDER: u8 = 1;
/// `save`'s flags (version 7, design D5 of `diff-save`): track the
/// cell's pages after it, send only those changed since a tracked save.
const SAVE_TRACK: u8 = 1;
const SAVE_DIFF: u8 = 2;
const PROFILE_SHIFT: u8 = 1;

impl Default for Run {
    fn default() -> Self {
        Self {
            image: Vec::new(),
            files_from: Vec::new(),
            argv: Vec::new(),
            envp: Vec::new(),
            files: Vec::new(),
            input: false,
            placement: Placement::root(),
            watch: false,
            accel: Vec::new(),
            digest: None,
            budgets: Budgets::NONE,
            volumes: Vec::new(),
            modules: None,
            builder: false,
            cpu_profile: CpuProfile::Host,
        }
    }
}

/// A request, host to kernel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Start a cell; replies [`Body::Cell`].
    Run(Run),
    /// The rows of `list`, `grants` or `approvals` numbered from `from` on
    /// (version 8, design D1 of `list-in-parts`); replies [`Body::Part`].
    From {
        from: u32,
        request: alloc::boxed::Box<Request>,
    },
    /// Every cell the kernel knows; replies [`Body::List`].
    List,
    /// Suspend a running cell into a snapshot; replies [`Body::Bytes`],
    /// the snapshot's size.
    Suspend(u32),
    /// Resume a suspended cell, same identifier.
    Resume(u32),
    /// Fork a running cell into `n` new ones, its siblings, or make `n`
    /// cells of a template, placed by `placement` (version 4: a running
    /// cell's copies take only the default); replies [`Body::Cells`]. With
    /// `watch`, their output streams to this request (version 4).
    Fork {
        cell: u32,
        n: u32,
        placement: Placement,
        watch: bool,
    },
    /// End a cell, or forget one that ended.
    Kill(u32),
    /// End a cell and its whole subtree, whatever their policy for when a
    /// parent ends (version 4).
    KillTree(u32),
    /// Send signal `sig` (1 to 64) to a cell, its process group (`group`,
    /// what `attach` sends), or every live cell of its subtree (`tree`);
    /// replies [`Body::Signaled`] (version 10, design D9 of
    /// `add-signals`). A `kill` frame with one more byte: the signal in
    /// its low seven bits, the group in bit 7.
    Signal {
        cell: u32,
        sig: u8,
        group: bool,
        tree: bool,
    },
    /// Suspend every running cell of a subtree (version 4); replies
    /// [`Body::Cells`], those suspended.
    SuspendTree(u32),
    /// Resume every suspended cell of a subtree (version 4); replies
    /// [`Body::Cells`], those resumed.
    ResumeTree(u32),
    /// Move a cell under `to`, or make it a root (`to` 0) (version 4),
    /// with an exclusive set of CPUs, one bit each, for a root (version 5;
    /// 0: none).
    Reparent { cell: u32, to: u32, cpus: u64 },
    /// Set a cell's egress policy and ceiling: narrowing for a non-root,
    /// any for a root (version 4).
    Policy {
        cell: u32,
        egress: Egress,
        ceiling: Option<Egress>,
    },
    /// Set a cell's limits, within its parent's free budget (version 4),
    /// and its own network budget and deadline (version 6, a trailing
    /// record written only when `budgets` changes something).
    Limits {
        cell: u32,
        limits: Limits,
        budgets: Budgets,
    },
    /// `request` from a client limited to `root`'s subtree (version 4,
    /// `rhizo scope`): the kernel refuses any target outside it, a move
    /// out of it, and widening. Without `save` it refuses all that sends a
    /// cell's memory or files to the host (version 14). Never nested.
    Scoped {
        root: u32,
        save: bool,
        request: alloc::boxed::Box<Request>,
    },
    /// Stream the cell's output: what it printed so far, then as it prints,
    /// as [`Message::Output`], then [`Message::Ended`] when it ends.
    Output(u32),
    /// Create or replace a file in a running cell's files.
    WriteFile {
        cell: u32,
        path: Vec<u8>,
        data: Vec<u8>,
    },
    /// Memory and cells; replies [`Body::Stats`].
    Stats,
    /// Power the machine off after replying.
    Shutdown,
    /// Write bytes into a running cell's standard input (a cell started
    /// with [`Run::input`]), whole or not at all; at most [`MAX_INPUT`].
    Input { cell: u32, data: Vec<u8> },
    /// Close the host's end of a running cell's standard input: once the
    /// cell has read what is left, it reads end of file.
    CloseInput(u32),
    /// Freeze a running cell into a template: it never runs again, and
    /// [`Request::Fork`] makes cells from it.
    Freeze(u32),
    /// Send the snapshot of a suspended cell or a template, as bytes that
    /// stand alone, over TCP to `port` at `host` (the host as the guest
    /// reaches it, through the network card); replies [`Body::Bytes`],
    /// their total, once the host has them all. With `track` (version 7,
    /// design D5 of `diff-save`), the kernel then marks the cell's pages
    /// clean under a new export id, and replies [`Body::Saved`]; with
    /// `since`, the export id of the cell's last tracked save, it sends
    /// only the pages written since, the others as references to that
    /// save ([`Error::NotTracked`] if it is not the last).
    Save {
        cell: u32,
        host: Host,
        track: bool,
        since: Option<u64>,
    },
    /// Send, as [`Request::Save`] does, one bundle of a subtree every cell
    /// of which is suspended, with the channels between its members
    /// (version 4, design D13 of `add-cell-hierarchy`: `save`'s tree flag,
    /// written only when set, so a `save` reads as before).
    SaveTree { cell: u32, host: Host },
    /// Send, as [`Request::Save`] does, the snapshot of a suspended cell
    /// or a template with the live views it receives exported as snapshot
    /// views (version 4, `rhizo save --with-views`, design D11 of
    /// `add-cell-hierarchy`: `save`'s flag set to 2).
    SaveViews { cell: u32, host: Host },
    /// Publish a template (version 4, design D21 of `add-cell-hierarchy`):
    /// its copies placed in any domain share its frames. Refused for a
    /// template whose cell reached the network card unless `attest`: the
    /// host's word that it holds no secret, which the kernel audits.
    Publish { cell: u32, attest: bool },
    /// End a template's publication (version 4): later copies placed in
    /// another domain are full copies.
    Withdraw(u32),
    /// Grant running cell `to` `object` with `rights` (at most the
    /// object's, [`Grantable::rights`]) as `/run/rhizo/cell/<label>`, for
    /// a channel `chan/<label>` in both cells (version 4, design D9 of
    /// `add-cell-hierarchy`), for an accelerator `accel/<label>` (version
    /// 6); replies [`Body::Grants`], the grants made.
    Grant {
        to: u32,
        object: Grantable,
        rights: u16,
        label: Vec<u8>,
    },
    /// Revoke a grant and everything derived from it (version 4).
    Revoke(u32),
    /// The adds of modules waiting for the operator (version 5, design D2
    /// of `add-cell-modules`); replies [`Body::Approvals`].
    Approvals,
    /// Approve or deny the waiting add `id` (version 5). An approval
    /// carries what the operator was `shown` (version 12), and holds only
    /// if that is what waits.
    Answer {
        id: u32,
        approve: bool,
        shown: Option<Box<cell::Approval>>,
    },
    /// The grants a cell holds or that are on it, every grant for 0
    /// (version 4); replies [`Body::Grants`].
    Grants(u32),
    /// Fetch a snapshot of `size` bytes over TCP from `port` at `host`, and
    /// make it a suspended cell, or a template; replies [`Body::Cell`]. A
    /// bundle ([`Request::SaveTree`]) becomes running cells, its root a
    /// root (version 4); replies [`Body::Cells`].
    Load {
        size: u64,
        template: bool,
        host: Host,
        /// Where the cell goes (version 4): a template at once, a
        /// suspended cell when it is resumed.
        placement: Placement,
        /// Labels of cell handles its snapshot records, each bound to a
        /// cell of this kernel when it is resumed (version 4, `load
        /// --bind`): the only handles a loaded cell holds. Written only
        /// when there are some, so a load without them reads as before.
        bind: Vec<Bind>,
        /// Accelerator handles the host gives a loaded cell when it is
        /// resumed, each under the label its snapshot's model sessions
        /// were opened under, which they are put back on (version 6,
        /// `load --bind-accel`, design D10 of `add-accelerators`). Written
        /// only when there are some, after `bind` (then written even if
        /// empty): a load without them reads as before.
        bind_accel: Vec<AccelGrant>,
        /// Volumes bound to the labels its snapshot records, each label
        /// once (version 16). Written only when there are some, after
        /// `bind_accel` (then written even if empty).
        bind_volume: Vec<VolumeBind>,
    },
    /// [`Load`](Self::Load) a template that is an image: each [`Run`] of
    /// `digest` starts from its files (version 19, design D7 of
    /// `add-images`). A second one of a digest is refused. Replies
    /// [`Body::Cell`].
    LoadImage {
        size: u64,
        host: Host,
        digest: [u8; 32],
    },
    /// The deny floor no egress policy reaches (version 4, design D7 of
    /// `add-cell-hierarchy`), in place of the one before: `deny`, beyond
    /// the host's own addresses as the guest sees them (always in it), and
    /// the exact endpoints `carved` out of it (the model's). Sent by
    /// `rhizo up` after the hello; never scoped. `index`, carved out for
    /// builder cells only (the package proxy, version 6, design D5 of
    /// `add-cell-modules`), is written only when there are some, so a
    /// floor without them reads as before.
    Floor {
        deny: Vec<Rule>,
        carved: Vec<Rule>,
        index: Vec<Rule>,
    },
    /// Register accelerator `name`, served by the broker at the kernel's
    /// `accel=`: the models it serves, the budget its handles are carved
    /// from and the key the kernel and the broker prove to each other
    /// (version 11). Replies [`Body::None`].
    Accel {
        name: Vec<u8>,
        models: Vec<[u8; 32]>,
        budget: AccelBudget,
        key: AccelKey,
    },
    /// The accelerators and the handles on them; replies
    /// [`Body::Accels`] (version 6).
    Accels,
    /// Register template `template` in the kernel's module table as module
    /// `name` at `version` (version 6, design D4 of `add-cell-modules`):
    /// its file's BLAKE2b-512 `digest`, loaded `unsigned` or verified by
    /// the host, asking for `egress` and running in at least `min`.
    /// Replies [`Body::None`].
    LoadModule {
        template: u32,
        name: Vec<u8>,
        version: Vec<u8>,
        digest: [u8; 64],
        unsigned: bool,
        egress: Egress,
        min: Limits,
    },
    /// The module table; replies [`Body::Modules`] (version 6).
    Modules,
    /// Drop module `name` at `version` from the table, so that no add
    /// makes it again, and with `kill` end its children (version 6);
    /// replies [`Body::Cells`], the cells ended.
    UnloadModule {
        name: Vec<u8>,
        version: Vec<u8>,
        kill: bool,
    },
    /// Take the lockfiles cells asked for modules with (version 6, design
    /// D5 of `add-cell-modules`): the kernel forgets them once replied,
    /// and each asker may ask again. Replies [`Body::ModuleRequests`].
    ModuleRequests,
    /// End the watch of request `id` (an `output`, or a watching `run` or
    /// `fork`) on `cells` (version 9, design D1 of `end-watches`): sent by the host's relay when its client is gone.
    /// Cells that are gone, or outside a scoped request's subtree, are
    /// skipped. Replies `Done` with no body, listed or not.
    Unwatch { id: u32, cells: Vec<u32> },
    /// Connect to `port` of the cell's own network for a client of a
    /// published port (design D4 of `publish-ports`). This request's
    /// identifier is the connection's number from then on. Only the host's
    /// server sends it.
    Connect { cell: u32, port: u16 },
    /// A piece of `connection`, to its cell. No reply, and nothing happens
    /// if there is no such connection. Only the host's server sends it.
    Bytes { connection: u32, piece: Piece },
    /// The volumes of the VM's store (version 16, design D9 of
    /// `add-volumes`); replies [`Body::Volumes`].
    Volumes,
    /// Make volume `name`, empty (version 16), which can grow to `most`
    /// blocks (version 18), or as far as the kernel decides; replies its row
    /// in a [`Body::Volumes`].
    VolumeCreate {
        name: Vec<u8>,
        shape: VolumeShape,
        most: Option<u32>,
    },
    /// Let volume `name` hold so many blocks and files, 0: as many as now
    /// (version 18); replies its row in a [`Body::Volumes`].
    VolumeGrow {
        name: Vec<u8>,
        blocks: u32,
        files: u32,
    },
    /// Remove volume `name`, which no cell holds (version 16); replies
    /// [`Body::None`].
    VolumeRemove(Vec<u8>),
    /// What the running and suspended cells numbered from `from` on use, or
    /// `cell` alone, 0: every one (version 17, design D3 of
    /// `show-cell-usage`); replies a [`Body::Part`] of [`Body::Usage`].
    Usage { from: u32, cell: u32 },
    /// The names of directory `path` among a running cell's own files, those
    /// after `after` in their order or from the first when it is empty
    /// (version 20, design D8 of `add-web-chat`); replies [`Body::Files`].
    Files {
        cell: u32,
        path: Vec<u8>,
        after: Vec<u8>,
    },
    /// At most `len` bytes from `at` on, and at most [`MAX_READ`], of a
    /// regular file among a running cell's own (version 20); replies
    /// [`Body::File`].
    ReadFile {
        cell: u32,
        path: Vec<u8>,
        at: u64,
        len: u32,
    },
}

/// A lockfile a cell asked for a module with, in a
/// [`Body::ModuleRequests`] (version 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleRequest {
    /// The kernel's number for it, which the cell was replied.
    pub id: u32,
    /// The asker, by the host's identifier.
    pub cell: u32,
    pub lockfile: Vec<u8>,
}

/// One module of the kernel's table, in a [`Body::Modules`] (version 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleInfo {
    pub name: Vec<u8>,
    pub version: Vec<u8>,
    /// The BLAKE2b-512 of its file.
    pub digest: [u8; 64],
    pub unsigned: bool,
    /// Its template, by the host's identifier.
    pub template: u32,
    /// Its module children alive, by the host's identifiers.
    pub children: Vec<u32>,
}

/// Where the guest reaches the host's end of a transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Host {
    pub ip: [u8; 4],
    pub port: u16,
    /// A random number for this transfer only: the kernel sends it first
    /// on the connection, and the host takes no other (design D2 of
    /// `snapshots-on-disk`).
    pub token: u64,
}

/// The rights a client of `rhizo scope` has beyond its subtree's.
mod scope {
    /// It may have a cell's memory and files sent to the host.
    pub const SAVE: u8 = 1;
}

/// A label of a loaded snapshot's cell handles, bound to a cell of this
/// kernel (`load --bind`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bind {
    pub label: Vec<u8>,
    pub cell: u32,
    /// The rights the operator states, of which the handle gets those the
    /// file also records (version 14, change `bind-states-the-rights`).
    pub rights: u16,
}

/// Refuses `items` if two have the same `key`.
fn distinct<T>(items: &[T], key: impl Fn(&T) -> &Vec<u8>) -> Result<(), Error> {
    let mut keys: Vec<_> = items.iter().map(key).collect();
    keys.sort_unstable();
    match keys.windows(2).any(|k| k[0] == k[1]) {
        true => Err(Error::Malformed),
        false => Ok(()),
    }
}

impl Request {
    /// The payload of a `bytes` request without data: connection, count,
    /// end and length.
    const EMPTY_BYTES: usize = 4 + 4 + 1 + 4;

    /// The `n` copies of `cell`, placed as the defaults say.
    pub fn fork(cell: u32, n: u32) -> Self {
        Request::Fork {
            cell,
            n,
            placement: Placement::root(),
            watch: false,
        }
    }

    /// The frame of this request, in the current version.
    pub fn encode(&self, id: u32) -> Vec<u8> {
        // Every request has a frame in the current version.
        self.encode_as(VERSION, id).unwrap_or_default()
    }

    /// Whether it lists, makes, grows, removes, grants or binds a volume (version
    /// 16). What a scope wraps is asked itself.
    pub fn names_volumes(&self) -> bool {
        match self {
            Request::Run(run) => !run.volumes.is_empty(),
            Request::Load { bind_volume, .. } => !bind_volume.is_empty(),
            Request::Grant { object, .. } => matches!(object, Grantable::Volume { .. }),
            Request::Volumes
            | Request::VolumeCreate { .. }
            | Request::VolumeGrow { .. }
            | Request::VolumeRemove(_) => true,
            _ => false,
        }
    }

    /// The frame of this request in `version` ([`VERSION`] or
    /// [`PREVIOUS`]); [`Error::Version`] for another, and in the one before
    /// for what only this one has: a cell's files.
    pub fn encode_as(&self, version: u8, id: u32) -> Result<Vec<u8>, Error> {
        match self {
            Request::Files { .. } | Request::ReadFile { .. } if version != VERSION => {
                return Err(Error::Version);
            }
            _ if version != VERSION && version != PREVIOUS => return Err(Error::Version),
            _ => {}
        }
        let mut w = Writer::default();
        let kind = match self {
            Request::Run(run) => {
                w.bytes(&run.image).bytes(&run.files_from);
                w.list(&run.argv, |w, a| {
                    w.bytes(a);
                });
                w.list(&run.envp, |w, e| {
                    w.bytes(e);
                });
                w.list(&run.files, |w, (path, data)| {
                    w.bytes(path).bytes(data);
                });
                let budgets = run.budgets != Budgets::NONE;
                w.u8(run.input as u8)
                    .placement(&run.placement)
                    .u8((run.watch as u8 * WATCH)
                        | (!run.volumes.is_empty() as u8 * VOLUMES)
                        | (run.digest.is_some() as u8 * DIGEST)
                        | (budgets as u8 * BUDGETS));
                if !run.volumes.is_empty() {
                    w.list(&run.volumes, |w, v| {
                        w.bytes(&v.name).bytes(&v.at).u8(v.write as u8);
                    });
                }
                if let Some(digest) = &run.digest {
                    w.raw(digest);
                }
                if budgets {
                    w.budgets(&run.budgets);
                }
                w.accel_grants(&run.accel);
                if let Some(m) = &run.modules {
                    w.modules(m);
                }
                let flags =
                    (run.builder as u8 * BUILDER) | ((run.cpu_profile as u8) << PROFILE_SHIFT);
                if flags != 0 {
                    w.u8(flags);
                }
                kind::RUN
            }
            Request::List => kind::LIST,
            Request::Suspend(cell) | Request::SuspendTree(cell) => {
                w.u32(*cell)
                    .u8(matches!(self, Request::SuspendTree(_)) as u8);
                kind::SUSPEND
            }
            Request::Resume(cell) | Request::ResumeTree(cell) => {
                w.u32(*cell)
                    .u8(matches!(self, Request::ResumeTree(_)) as u8);
                kind::RESUME
            }
            Request::Fork {
                cell,
                n,
                placement,
                watch,
            } => {
                w.u32(*cell).u32(*n).placement(placement).u8(*watch as u8);
                kind::FORK
            }
            Request::Kill(cell) | Request::KillTree(cell) => {
                w.u32(*cell).u8(matches!(self, Request::KillTree(_)) as u8);
                kind::KILL
            }
            Request::Signal {
                cell,
                sig,
                group,
                tree,
            } => {
                w.u32(*cell)
                    .u8(*tree as u8)
                    .u8(sig & 0x7f | (*group as u8) << 7);
                kind::KILL
            }
            Request::Output(cell) => {
                w.u32(*cell);
                kind::OUTPUT
            }
            Request::WriteFile { cell, path, data } => {
                w.u32(*cell).bytes(path).bytes(data);
                kind::WRITE_FILE
            }
            Request::Stats => kind::STATS,
            Request::Shutdown => kind::SHUTDOWN,
            Request::Input { cell, data } => {
                w.u32(*cell).bytes(data);
                kind::INPUT
            }
            Request::CloseInput(cell) => {
                w.u32(*cell);
                kind::CLOSE_INPUT
            }
            Request::Freeze(cell) => {
                w.u32(*cell);
                kind::FREEZE
            }
            Request::Save {
                cell,
                host,
                track,
                since,
            } => {
                w.u32(*cell).host(host);
                // The flags (version 7), after a tree flag of 0, are
                // written only when set, and the export id only with the
                // diff flag: one encoding each.
                let flags = (*track as u8 * SAVE_TRACK) | (since.is_some() as u8 * SAVE_DIFF);
                if flags != 0 {
                    w.u8(0).u8(flags);
                    if let Some(since) = since {
                        w.u64(*since);
                    }
                }
                kind::SAVE
            }
            Request::SaveTree { cell, host } | Request::SaveViews { cell, host } => {
                let tree = matches!(self, Request::SaveTree { .. });
                w.u32(*cell).host(host).u8(if tree { 1 } else { 2 });
                kind::SAVE
            }
            Request::Load {
                size,
                template,
                host,
                placement,
                bind,
                bind_accel,
                bind_volume,
            } => {
                w.u64(*size).u8(*template as u8).host(host);
                w.placement(placement);
                let accel = !bind_accel.is_empty() || !bind_volume.is_empty();
                if !bind.is_empty() || accel {
                    w.list(bind, |w, b| {
                        w.bytes(&b.label).u32(b.cell).u16(b.rights);
                    });
                }
                if accel {
                    w.accel_grants(bind_accel);
                }
                if !bind_volume.is_empty() {
                    w.list(bind_volume, |w, b| {
                        w.bytes(&b.label).bytes(&b.name).u8(b.write as u8);
                    });
                }
                kind::LOAD
            }
            Request::LoadImage { size, host, digest } => {
                w.u64(*size).host(host).raw(digest);
                kind::LOAD_IMAGE
            }
            Request::Reparent { cell, to, cpus } => {
                w.u32(*cell).u32(*to).u64(*cpus);
                kind::REPARENT
            }
            Request::Policy {
                cell,
                egress,
                ceiling,
            } => {
                w.u32(*cell).egress(egress).ceiling(ceiling);
                kind::POLICY
            }
            Request::Limits {
                cell,
                limits,
                budgets,
            } => {
                w.u32(*cell).limits(limits);
                if *budgets != Budgets::NONE {
                    w.budgets(budgets);
                }
                kind::LIMITS
            }
            Request::Floor {
                deny,
                carved,
                index,
            } => {
                w.rules(deny).rules(carved);
                if !index.is_empty() {
                    w.rules(index);
                }
                kind::FLOOR
            }
            Request::Publish { cell, attest } => {
                w.u32(*cell).u8(*attest as u8);
                kind::PUBLISH
            }
            Request::Withdraw(cell) => {
                w.u32(*cell);
                kind::WITHDRAW
            }
            Request::Grant {
                to,
                object,
                rights,
                label,
            } => {
                w.u32(*to);
                match object {
                    Grantable::Cell(c) => w.u8(0).u32(*c),
                    Grantable::Channel(c) => w.u8(1).u32(*c),
                    Grantable::Accel { accel, budget } => w.u8(2).u32(*accel).accel_budget(budget),
                    Grantable::Volume { name, at } => w.u8(3).bytes(name).bytes(at),
                };
                w.u16(*rights).bytes(label);
                kind::GRANT
            }
            Request::Revoke(grant) => {
                w.u32(*grant);
                kind::REVOKE
            }
            Request::Grants(cell) => {
                w.u32(*cell);
                kind::GRANTS
            }
            Request::Scoped {
                root,
                save,
                request,
            } => {
                // A nested one is written, and refused when read.
                let inner = request.encode_as(version, 0)?;
                w.u32(*root);
                w.u8(if *save { scope::SAVE } else { 0 });
                w.u8(inner[3]).bytes(&inner[HEADER_LEN..]);
                kind::SCOPED
            }
            Request::From { from, request } => {
                // Another than a list is written, and refused when read.
                let inner = request.encode_as(version, 0)?;
                w.u32(*from).u8(inner[3]).bytes(&inner[HEADER_LEN..]);
                kind::FROM
            }
            Request::Approvals => kind::APPROVALS,
            Request::Answer { id, approve, shown } => {
                w.u32(*id).u8(*approve as u8);
                if let Some(shown) = shown {
                    shown.write(&mut w);
                }
                kind::ANSWER
            }
            Request::Accel {
                name,
                models,
                budget,
                key,
            } => {
                w.bytes(name).list(models, |w, m| {
                    w.0.extend_from_slice(m);
                });
                w.accel_budget(budget);
                w.0.extend_from_slice(&key.0);
                kind::ACCEL
            }
            Request::Accels => kind::ACCELS,
            Request::LoadModule {
                template,
                name,
                version,
                digest,
                unsigned,
                egress,
                min,
            } => {
                w.u32(*template).bytes(name).bytes(version);
                w.0.extend_from_slice(digest);
                w.u8(*unsigned as u8).egress(egress).limits(min);
                kind::LOAD_MODULE
            }
            Request::Modules => kind::MODULES,
            Request::UnloadModule {
                name,
                version,
                kill,
            } => {
                w.bytes(name).bytes(version).u8(*kill as u8);
                kind::UNLOAD_MODULE
            }
            Request::ModuleRequests => kind::MODULE_REQUESTS,
            Request::Unwatch { id, cells } => {
                w.u32(*id).list(cells, |w, c| {
                    w.u32(*c);
                });
                kind::UNWATCH
            }
            Request::Connect { cell, port } => {
                w.u32(*cell).u16(*port);
                kind::CONNECT
            }
            Request::Bytes { connection, piece } => {
                piece.write(w.u32(*connection));
                kind::BYTES
            }
            Request::Volumes => kind::VOLUMES,
            Request::VolumeCreate { name, shape, most } => {
                w.bytes(name).volume_shape(shape);
                // Only when given: one encoding.
                if let Some(most) = most {
                    w.u32(*most);
                }
                kind::VOLUME_CREATE
            }
            Request::VolumeGrow {
                name,
                blocks,
                files,
            } => {
                w.bytes(name).u32(*blocks).u32(*files);
                kind::VOLUME_GROW
            }
            Request::VolumeRemove(name) => {
                w.bytes(name);
                kind::VOLUME_REMOVE
            }
            Request::Usage { from, cell } => {
                w.u32(*from).u32(*cell);
                kind::USAGE
            }
            Request::Files { cell, path, after } => {
                w.u32(*cell).bytes(path).bytes(after);
                kind::FILES
            }
            Request::ReadFile {
                cell,
                path,
                at,
                len,
            } => {
                w.u32(*cell).bytes(path).u64(*at).u32(*len);
                kind::READ_FILE
            }
        };
        Ok(encode_frame_as(version, kind, id, &w.0))
    }

    /// The request a frame carries, in its version ([`VERSION`] or
    /// [`PREVIOUS`]).
    pub fn decode(frame: &Frame) -> Result<Self, Error> {
        if frame.version != VERSION && frame.version != PREVIOUS {
            return Err(Error::Version);
        }
        let mut r = Reader(&frame.payload, frame.version == VERSION);
        let request = Self::read(frame.kind, &mut r, true)?;
        r.end()?;
        Ok(request)
    }

    /// A `run` request in `r`.
    fn read_run(r: &mut Reader<'_>) -> Result<Run, Error> {
        let mut run = Run {
            image: r.bytes()?,
            files_from: r.bytes()?,
            argv: r.list(Reader::bytes)?,
            envp: r.list(Reader::bytes)?,
            files: r.list(|r| Ok((r.bytes()?, r.bytes()?)))?,
            input: r.flag()?,
            placement: r.placement()?,
            ..Run::default()
        };
        let watch = r.u8()?;
        let known = WATCH | VOLUMES | DIGEST | BUDGETS;
        if watch & !known != 0 {
            return Err(Error::Malformed);
        }
        run.watch = watch & WATCH != 0;
        if watch & VOLUMES != 0 {
            run.volumes = r.volumes(|r| {
                Ok(VolumeGrant {
                    name: r.bytes()?,
                    at: r.bytes()?,
                    write: r.flag()?,
                })
            })?;
            // One cell holds one grant on a volume.
            distinct(&run.volumes, |v| &v.name)?;
        }
        if watch & DIGEST != 0 {
            run.digest = Some(r.digest()?);
            if !run.files_from.is_empty() {
                return Err(Error::Malformed);
            }
        }
        if watch & BUDGETS != 0 {
            run.budgets = r.budgets()?;
        }
        run.accel = r.accel_grants()?;

        // Present only when there is one: one encoding each. A policy takes
        // more than the one byte of the flags.
        if r.0.len() > 1 {
            run.modules = Some(alloc::boxed::Box::new(r.modules()?));
        }
        // The flags byte, present only when a flag is set: one encoding.
        if !r.0.is_empty() {
            let flags = r.u8()?;
            run.builder = flags & BUILDER != 0;
            run.cpu_profile = match flags >> PROFILE_SHIFT {
                0 if flags != 0 => CpuProfile::Host,
                1 => CpuProfile::Baseline,
                _ => return Err(Error::Malformed),
            };
        }
        Ok(run)
    }

    /// The request of `kind` in `r`; `outer`: it may be a scoped one.
    fn read(kind: u8, r: &mut Reader<'_>, outer: bool) -> Result<Self, Error> {
        let tree = Reader::flag;
        let request = match kind {
            kind::RUN => Request::Run(Self::read_run(r)?),
            kind::LIST => Request::List,
            kind::SUSPEND => {
                let cell = r.u32()?;
                if tree(r)? {
                    Request::SuspendTree(cell)
                } else {
                    Request::Suspend(cell)
                }
            }
            kind::RESUME => {
                let cell = r.u32()?;
                if tree(r)? {
                    Request::ResumeTree(cell)
                } else {
                    Request::Resume(cell)
                }
            }
            kind::FORK => Request::Fork {
                cell: r.u32()?,
                n: r.u32()?,
                placement: r.placement()?,
                watch: r.flag()?,
            },
            kind::KILL => {
                let (cell, tree) = (r.u32()?, tree(r)?);
                match r.0.first() {
                    Some(&byte) => {
                        r.u8()?;
                        Request::Signal {
                            cell,
                            sig: byte & 0x7f,
                            group: byte & 0x80 != 0,
                            tree,
                        }
                    }
                    _ if tree => Request::KillTree(cell),
                    _ => Request::Kill(cell),
                }
            }
            kind::OUTPUT => Request::Output(r.u32()?),
            kind::WRITE_FILE => Request::WriteFile {
                cell: r.u32()?,
                path: r.bytes()?,
                data: r.bytes()?,
            },
            kind::STATS => Request::Stats,
            kind::SHUTDOWN => Request::Shutdown,
            kind::INPUT => {
                let cell = r.u32()?;
                let data = r.bytes()?;
                if data.len() > MAX_INPUT {
                    return Err(Error::TooLarge);
                }
                Request::Input { cell, data }
            }
            kind::CLOSE_INPUT => Request::CloseInput(r.u32()?),
            kind::FREEZE => Request::Freeze(r.u32()?),
            kind::SAVE => {
                let (cell, host) = (r.u32()?, r.host()?);
                // The flag (1: the tree, 2: with views) is written only
                // when set, or before the save's flags (version 7): one
                // encoding each.
                match (!r.0.is_empty()).then(|| r.u8()).transpose()? {
                    None => Request::Save {
                        cell,
                        host,
                        track: false,
                        since: None,
                    },
                    Some(0) => {
                        let flags = r.u8()?;
                        if flags == 0 || flags & !(SAVE_TRACK | SAVE_DIFF) != 0 {
                            return Err(Error::Malformed);
                        }
                        let since = match flags & SAVE_DIFF != 0 {
                            true => Some(r.u64()?),
                            false => None,
                        };
                        Request::Save {
                            cell,
                            host,
                            track: flags & SAVE_TRACK != 0,
                            since,
                        }
                    }
                    Some(1) => Request::SaveTree { cell, host },
                    Some(2) => Request::SaveViews { cell, host },
                    Some(_) => return Err(Error::Malformed),
                }
            }
            kind::LOAD => {
                let (size, template, host) = (r.u64()?, r.flag()?, r.host()?);
                let placement = r.placement()?;
                // Each present only when there are some (`bind`, empty,
                // when accelerator bindings follow): one encoding each.
                let bind = match r.0.is_empty() {
                    true => None,
                    false => Some(r.list(|r| {
                        Ok(Bind {
                            label: r.bytes()?,
                            cell: r.u32()?,
                            rights: r.u16()?,
                        })
                    })?),
                };
                let bind_accel = match !r.0.is_empty() {
                    true => Some(r.accel_grants()?),
                    false => None,
                };
                let bind_volume = match !r.0.is_empty() {
                    true => r.volumes(|r| {
                        Ok(VolumeBind {
                            label: r.bytes()?,
                            name: r.bytes()?,
                            write: r.flag()?,
                        })
                    })?,
                    false => Vec::new(),
                };
                // The second would stay attached for no cell.
                distinct(&bind_volume, |b| &b.label)?;
                // The last list written holds some.
                let last = match (&bind, &bind_accel) {
                    _ if !bind_volume.is_empty() => 1,
                    (_, Some(a)) => a.len(),
                    (Some(b), None) => b.len(),
                    (None, None) => 1,
                };
                if last == 0 {
                    return Err(Error::Malformed);
                }
                let (bind, bind_accel) = (bind.unwrap_or_default(), bind_accel.unwrap_or_default());
                if bind.iter().any(|b| b.rights & !rights::CELL != 0) {
                    return Err(Error::Malformed); // unknown rights
                }
                Request::Load {
                    size,
                    template,
                    host,
                    placement,
                    bind,
                    bind_accel,
                    bind_volume,
                }
            }
            kind::LOAD_IMAGE => Request::LoadImage {
                size: r.u64()?,
                host: r.host()?,
                digest: r.digest()?,
            },
            kind::REPARENT => Request::Reparent {
                cell: r.u32()?,
                to: r.u32()?,
                cpus: r.u64()?,
            },
            kind::POLICY => Request::Policy {
                cell: r.u32()?,
                egress: r.opening()?,
                ceiling: r.ceiling()?,
            },
            kind::LIMITS => Request::Limits {
                cell: r.u32()?,
                limits: r.limits()?,
                // Present only when it changes something: one encoding.
                budgets: match !r.0.is_empty() {
                    true => r.budgets()?,
                    false => Budgets::NONE,
                },
            },
            kind::PUBLISH => Request::Publish {
                cell: r.u32()?,
                attest: r.flag()?,
            },
            kind::WITHDRAW => Request::Withdraw(r.u32()?),
            kind::GRANT => {
                let to = r.u32()?;
                let object = match r.u8()? {
                    0 => Grantable::Cell(r.u32()?),
                    1 => Grantable::Channel(r.u32()?),
                    2 => Grantable::Accel {
                        accel: r.u32()?,
                        budget: r.accel_budget()?,
                    },
                    3 => Grantable::Volume {
                        name: r.bytes()?,
                        at: r.bytes()?,
                    },
                    _ => return Err(Error::Malformed),
                };
                let rights = r.u16()?;
                if rights & !object.rights() != 0 {
                    return Err(Error::Malformed); // unknown rights
                }
                Request::Grant {
                    to,
                    object,
                    rights,
                    label: r.bytes()?,
                }
            }
            kind::REVOKE => Request::Revoke(r.u32()?),
            kind::GRANTS => Request::Grants(r.u32()?),
            kind::SCOPED if outer => {
                let root = r.u32()?;
                let save = match r.u8()? {
                    0 => false,
                    scope::SAVE => true,
                    _ => return Err(Error::Malformed), // unknown rights
                };
                let kind = r.u8()?;
                let payload = r.bytes()?;
                let mut inner = Reader(&payload, r.1);
                let request = Self::read(kind, &mut inner, false)?;
                inner.end()?;
                Request::Scoped {
                    root,
                    save,
                    request: alloc::boxed::Box::new(request),
                }
            }
            kind::SCOPED => return Err(Error::Malformed), // nested
            kind::FROM => {
                let from = r.u32()?;
                let kind = r.u8()?;
                if !matches!(kind, kind::LIST | kind::GRANTS | kind::APPROVALS) {
                    return Err(Error::Malformed);
                }
                let payload = r.bytes()?;
                let mut inner = Reader(&payload, r.1);
                let request = Self::read(kind, &mut inner, false)?;
                inner.end()?;
                Request::From {
                    from,
                    request: alloc::boxed::Box::new(request),
                }
            }
            kind::FLOOR => Request::Floor {
                deny: r.rules(false)?,
                carved: r.rules(false)?,
                index: match !r.0.is_empty() {
                    true => match r.rules(false)? {
                        index if index.is_empty() => return Err(Error::Malformed),
                        index => index,
                    },
                    false => Vec::new(),
                },
            },
            kind::APPROVALS => Request::Approvals,
            kind::ANSWER => Request::Answer {
                id: r.u32()?,
                approve: r.flag()?,
                shown: match r.0.is_empty() {
                    false => Some(Box::new(cell::Approval::read(r)?)),
                    true => None,
                },
            },
            kind::ACCEL => Request::Accel {
                name: r.bytes()?,
                models: r.list(|r| {
                    let mut m = [0; 32];
                    m.copy_from_slice(r.take(32)?);
                    Ok(m)
                })?,
                budget: r.accel_budget()?,
                key: {
                    let mut k = [0; 32];
                    k.copy_from_slice(r.take(32)?);
                    AccelKey(k)
                },
            },
            kind::ACCELS => Request::Accels,
            kind::LOAD_MODULE => Request::LoadModule {
                template: r.u32()?,
                name: r.bytes()?,
                version: r.bytes()?,
                digest: {
                    let mut d = [0; 64];
                    d.copy_from_slice(r.take(64)?);
                    d
                },
                unsigned: r.flag()?,
                egress: r.egress()?,
                min: r.limits()?,
            },
            kind::MODULES => Request::Modules,
            kind::UNLOAD_MODULE => Request::UnloadModule {
                name: r.bytes()?,
                version: r.bytes()?,
                kill: r.flag()?,
            },
            kind::MODULE_REQUESTS => Request::ModuleRequests,
            kind::UNWATCH => Request::Unwatch {
                id: r.u32()?,
                cells: r.list(Reader::u32)?,
            },
            kind::CONNECT => Request::Connect {
                cell: r.u32()?,
                port: r.u16()?,
            },
            kind::BYTES => Request::Bytes {
                connection: r.u32()?,
                piece: Piece::read(r)?,
            },
            kind::VOLUMES => Request::Volumes,
            kind::VOLUME_CREATE => Request::VolumeCreate {
                name: r.bytes()?,
                shape: r.volume_shape()?,
                most: match !r.0.is_empty() {
                    true => Some(r.u32()?),
                    false => None,
                },
            },
            kind::VOLUME_GROW => Request::VolumeGrow {
                name: r.bytes()?,
                blocks: r.u32()?,
                files: r.u32()?,
            },
            kind::VOLUME_REMOVE => Request::VolumeRemove(r.bytes()?),
            kind::USAGE => Request::Usage {
                from: r.u32()?,
                cell: r.u32()?,
            },
            kind::FILES if r.1 => Request::Files {
                cell: r.u32()?,
                path: r.bytes()?,
                after: r.bytes()?,
            },
            kind::READ_FILE if r.1 => Request::ReadFile {
                cell: r.u32()?,
                path: r.bytes()?,
                at: r.u64()?,
                len: r.u32()?,
            },
            _ => return Err(Error::UnknownKind),
        };
        Ok(request)
    }
}

/// Where a cell is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    /// In a snapshot of this many bytes.
    Suspended {
        bytes: u64,
    },
    /// It exited with this status.
    Exited(i32),
    /// It raised an exception and was ended.
    Fault,
    /// It was killed.
    Killed,
    /// It is a template.
    Template,
}

impl State {
    fn write(self, w: &mut Writer) {
        match self {
            State::Running => {
                w.u8(0);
            }
            State::Suspended { bytes } => {
                w.u8(1).u64(bytes);
            }
            State::Exited(code) => {
                w.u8(2).u32(code as u32);
            }
            State::Fault => {
                w.u8(3);
            }
            State::Killed => {
                w.u8(4);
            }
            State::Template => {
                w.u8(5);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(match r.u8()? {
            0 => State::Running,
            1 => State::Suspended { bytes: r.u64()? },
            2 => State::Exited(r.u32()? as i32),
            3 => State::Fault,
            4 => State::Killed,
            5 => State::Template,
            _ => return Err(Error::Malformed),
        })
    }
}

/// One cell in a [`Body::List`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellInfo {
    pub id: u32,
    /// The executable it was started from.
    pub image: Vec<u8>,
    pub state: State,
    /// Its place in the tree (version 4); `None` for a cell that ended, a
    /// loaded one not yet resumed, or from a version-3 kernel.
    pub tree: Option<TreeInfo>,
}

/// A cell's place in the tree and its policies, in a [`Body::List`]
/// (version 4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TreeInfo {
    /// Its parent (0: it is a root).
    pub parent: u32,
    /// The root of its domain (itself for a root; 0 if the host knows no
    /// such cell).
    pub root: u32,
    pub label: Vec<u8>,
    pub limits: Limits,
    pub egress: Egress,
    /// A module child: added by its parent from its module policy
    /// (version 5, design D1 of `add-cell-modules`).
    pub module: bool,
    /// Its module policy, if not the empty one (version 5): on a module
    /// child, the one its parent delegated (design D3a). Boxed: inline, it
    /// made the drop of every [`Message`] longer, one of which the kernel
    /// makes as each cell ends.
    pub modules: Option<alloc::boxed::Box<cell::Modules>>,
}

/// The kernel's memory and cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    pub running: u32,
    pub suspended: u32,
    pub ended: u32,
    pub templates: u32,
    /// Bytes held by snapshots of suspended cells.
    pub snapshot_bytes: u64,
    pub memory_total: u64,
    /// Bytes cells may still take: those free, less the kernel's reserve and
    /// what is set aside for cells with a memory limit.
    pub memory_free: u64,
}

/// What a successful request returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    None,
    Cell(u32),
    Cells(Vec<u32>),
    Bytes(u64),
    /// A tracked save's bytes and the export id it was given (version 7,
    /// design D5 of `diff-save`): what a later diff save names.
    Saved {
        bytes: u64,
        export_id: u64,
    },
    List(Vec<CellInfo>),
    Stats(Stats),
    /// Grants (version 4).
    Grants(Vec<GrantInfo>),
    /// Adds waiting for the operator, each with its number (version 5):
    /// the requester by the host's identifier.
    Approvals(Vec<(u32, cell::Approval)>),
    /// Accelerators and the host's handles on them (version 6).
    Accels(Vec<AccelInfo>),
    /// The kernel's module table (version 6).
    Modules(Vec<ModuleInfo>),
    /// Lockfiles cells asked for modules with (version 6).
    ModuleRequests(Vec<ModuleRequest>),
    /// What a signal from the host reached (version 10, design D9 of
    /// `add-signals`): the cells it was posted to, and the suspended ones
    /// that hold it until they are resumed.
    Signaled {
        sent: Vec<u32>,
        pending: Vec<u32>,
    },
    /// The volumes of the store (version 16).
    Volumes(Vec<VolumeInfo>),
    /// The cells a request made or resumed, bound to volumes that changed
    /// after the cells were saved: the names of those, at least one
    /// (version 16, design D8 of `add-volumes`).
    Newer {
        cells: Vec<u32>,
        volumes: Vec<Vec<u8>>,
    },
    /// What cells use (version 17).
    Usage(Vec<UsageInfo>),
    /// Part of a listing, the rows from a number on (version 8, design D1
    /// of `list-in-parts`): `body` has them.
    Part {
        /// The first number not examined: where the next part starts.
        next: u32,
        /// Above every number there is, or 0 when nothing is left.
        end: u32,
        /// Module children the listing leaves out: memory had no room to
        /// enter them in the kernel's table.
        left_out: u32,
        body: alloc::boxed::Box<Body>,
    },
    /// Names of a cell's directory, in their order (version 20); `more`:
    /// there are others after them.
    Files {
        rows: Vec<FileInfo>,
        more: bool,
    },
    /// Bytes of a cell's file, and its size as it was then (version 20).
    /// Fewer than were asked for when the file ends there or memory is short.
    File {
        size: u64,
        data: Vec<u8>,
    },
}

/// A name in a [`Body::Files`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub name: Vec<u8>,
    pub kind: FileKind,
}

/// What a name of a cell's directory is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// A regular file of so many bytes.
    File(u64),
    Dir,
    /// A symbolic link, not followed.
    Link,
    /// A socket's name: nothing to read.
    Other,
    /// Not the cell's own, and not entered: a view of another cell's files,
    /// a volume, or a directory the kernel keeps.
    Mount,
}

/// What a running or suspended cell uses, in a [`Body::Usage`] (version 17,
/// design D1 of `show-cell-usage`). What the kernel does not know is `None`,
/// never a zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageInfo {
    /// The cell, by the host's identifier.
    pub cell: u32,
    /// Its CPU time; `None` when this question starts the count.
    pub cpu: Option<CpuTime>,
    /// Bytes counted against its memory limit, or those of its snapshot.
    pub memory: u64,
    /// Its memory limit in bytes, `u64::MAX` without one.
    pub memory_limit: u64,
    /// What a suspended cell has in its snapshot only.
    pub open: Option<OpenUse>,
}

/// The CPU time a cell took in the `counted_ns` before the reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTime {
    pub ns: u64,
    pub counted_ns: u64,
}

/// What a running cell has open, with its limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenUse {
    /// Bytes its own files take, of those of its memory.
    pub files: u64,
    pub descriptors: u32,
    pub descriptor_limit: u32,
    pub sockets: u32,
    pub socket_limit: u32,
    /// Model sessions, and the tokens of their contexts; `None` when the
    /// kernel no longer keeps those of one.
    pub sessions: u32,
    pub tokens: Option<u64>,
}

impl UsageInfo {
    fn write(&self, w: &mut Writer) {
        w.u32(self.cell).u8(self.cpu.is_some() as u8);
        if let Some(c) = &self.cpu {
            w.u64(c.ns).u64(c.counted_ns);
        }
        w.u64(self.memory).u64(self.memory_limit);
        w.u8(self.open.is_some() as u8);
        if let Some(o) = &self.open {
            w.u64(o.files).u32(o.descriptors).u32(o.descriptor_limit);
            w.u32(o.sockets).u32(o.socket_limit).u32(o.sessions);
            w.u8(o.tokens.is_some() as u8);
            if let Some(t) = o.tokens {
                w.u64(t);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(UsageInfo {
            cell: r.u32()?,
            cpu: match r.flag()? {
                true => Some(CpuTime {
                    ns: r.u64()?,
                    counted_ns: r.u64()?,
                }),
                false => None,
            },
            memory: r.u64()?,
            memory_limit: r.u64()?,
            open: match r.flag()? {
                true => Some(OpenUse {
                    files: r.u64()?,
                    descriptors: r.u32()?,
                    descriptor_limit: r.u32()?,
                    sockets: r.u32()?,
                    socket_limit: r.u32()?,
                    sessions: r.u32()?,
                    tokens: if r.flag()? { Some(r.u64()?) } else { None },
                }),
                false => None,
            },
        })
    }
}

impl CellInfo {
    /// Its row in a list: `more` when some row there is a module child or
    /// holds a policy.
    fn write(&self, w: &mut Writer, more: bool) {
        w.u32(self.id).bytes(&self.image);
        self.state.write(w);
        let Some(t) = &self.tree else {
            w.u8(0);
            return;
        };
        w.u8(1).u32(t.parent).u32(t.root).bytes(&t.label);
        w.limits(&t.limits).egress(&t.egress);
        if more {
            w.u8(t.module as u8);
            match &t.modules {
                None => w.u8(0),
                Some(m) => w.u8(1).modules(m),
            };
        }
    }
}

impl GrantInfo {
    fn write(&self, w: &mut Writer) {
        w.u32(self.id).u32(self.holder);
        match self.object {
            Held::Cell(c) => w.u8(0).u32(c),
            Held::Endpoint(e) => w.u8(1).u32(e),
            Held::Accel(a) => w.u8(2).u32(a),
            Held::Volume(v) => w.u8(3).u32(v),
        };
        w.u16(self.rights).bytes(&self.label).u32(self.grantor);
        match self.parent {
            None => w.u8(0),
            Some(p) => w.u8(1).u32(p),
        };
    }
}

impl Body {
    fn write(&self, w: &mut Writer) {
        match self {
            Body::None => {
                w.u8(0);
            }
            Body::Cell(id) => {
                w.u8(1).u32(*id);
            }
            Body::Cells(ids) => {
                w.u8(2).list(ids, |w, id| {
                    w.u32(*id);
                });
            }
            Body::Bytes(n) => {
                w.u8(3).u64(*n);
            }
            Body::Saved { bytes, export_id } => {
                w.u8(3).u64(*bytes).u64(*export_id);
            }
            // Which cells are module children and their policies
            // (version 5) have a tag of their own (8); a list
            // without either keeps tag 4, the bytes it always had.
            Body::List(cells) => {
                let more = cells.iter().any(|c| {
                    c.tree
                        .as_ref()
                        .is_some_and(|t| t.module || t.modules.is_some())
                });
                w.u8(if more { 8 } else { 4 })
                    .list(cells, |w, c| c.write(w, more));
            }
            Body::Stats(s) => {
                w.u8(5)
                    .u32(s.running)
                    .u32(s.suspended)
                    .u32(s.ended)
                    .u32(s.templates)
                    .u64(s.snapshot_bytes)
                    .u64(s.memory_total)
                    .u64(s.memory_free);
            }
            Body::Grants(grants) => {
                w.u8(6).list(grants, |w, g| g.write(w));
            }
            Body::Approvals(waiting) => {
                w.u8(7).list(waiting, |w, (id, a)| {
                    w.u32(*id);
                    a.write(w);
                });
            }
            Body::Modules(modules) => {
                w.u8(10).list(modules, |w, m| {
                    w.bytes(&m.name).bytes(&m.version);
                    w.0.extend_from_slice(&m.digest);
                    w.u8(m.unsigned as u8).u32(m.template);
                    w.list(&m.children, |w, c| {
                        w.u32(*c);
                    });
                });
            }
            Body::ModuleRequests(asked) => {
                w.u8(11).list(asked, |w, m| {
                    w.u32(m.id).u32(m.cell).bytes(&m.lockfile);
                });
            }
            Body::Accels(accels) => {
                w.u8(9).list(accels, |w, a| {
                    w.u32(a.id).bytes(&a.name).u32(a.models);
                    w.accel_budget(&a.budget).list(&a.held, |w, u| {
                        w.u32(u.grant).u32(u.holder).u32(u.domain);
                        w.accel_budget(&u.budget).u32(u.sessions);
                    });
                });
            }
            Body::Part {
                next,
                end,
                left_out,
                body,
            } => {
                w.u8(12).u32(*next).u32(*end).u32(*left_out);
                body.write(w);
            }
            Body::Signaled { sent, pending } => {
                w.u8(13);
                for ids in [sent, pending] {
                    w.list(ids, |w, id| {
                        w.u32(*id);
                    });
                }
            }
            Body::Volumes(volumes) => {
                // With their room (version 18), a tag of its own.
                let more = volumes.iter().any(|v| v.room.is_some());
                w.u8(if more { 17 } else { 14 }).list(volumes, |w, v| {
                    w.bytes(&v.name).volume_shape(&v.shape);
                    match v.held {
                        None => w.u8(0),
                        Some(n) => w.u8(1).u32(n),
                    };
                    if !more {
                        return;
                    }
                    let Some(room) = &v.room else {
                        w.u8(0);
                        return;
                    };
                    w.u8(1).u32(room.blocks).u32(room.files);
                    match room.used {
                        None => w.u8(0),
                        Some((blocks, files)) => w.u8(1).u32(blocks).u32(files),
                    };
                });
            }
            Body::Newer { cells, volumes } => {
                w.u8(15).list(cells, |w, id| {
                    w.u32(*id);
                });
                w.list(volumes, |w, v| {
                    w.bytes(v);
                });
            }
            Body::Usage(rows) => {
                w.u8(16).list(rows, |w, u| u.write(w));
            }
            Body::Files { rows, more } => {
                w.u8(18).u8(*more as u8).list(rows, |w, f| {
                    w.bytes(&f.name);
                    match f.kind {
                        FileKind::File(size) => w.u8(0).u64(size),
                        FileKind::Dir => w.u8(1),
                        FileKind::Link => w.u8(2),
                        FileKind::Other => w.u8(3),
                        FileKind::Mount => w.u8(4),
                    };
                });
            }
            Body::File { size, data } => {
                w.u8(19).u64(*size).bytes(data);
            }
        }
    }

    /// The body in `r`; `outer`: it may be a part (version 8).
    fn read(r: &mut Reader<'_>, outer: bool) -> Result<Self, Error> {
        Ok(match r.u8()? {
            0 => Body::None,
            1 => Body::Cell(r.u32()?),
            2 => Body::Cells(r.list(Reader::u32)?),
            3 => match (r.u64()?, !r.0.is_empty()) {
                (bytes, true) => Body::Saved {
                    bytes,
                    export_id: r.u64()?,
                },
                (bytes, false) => Body::Bytes(bytes),
            },
            tag @ (4 | 8) => Body::List(r.list(|r| {
                Ok(CellInfo {
                    id: r.u32()?,
                    image: r.bytes()?,
                    state: State::read(r)?,
                    tree: if r.flag()? {
                        Some(TreeInfo {
                            parent: r.u32()?,
                            root: r.u32()?,
                            label: r.bytes()?,
                            limits: r.limits()?,
                            egress: r.opening()?,
                            module: tag == 8 && r.flag()?,
                            modules: match tag == 8 && r.flag()? {
                                true => Some(alloc::boxed::Box::new(r.modules()?)),
                                false => None,
                            },
                        })
                    } else {
                        None
                    },
                })
            })?),
            5 => Body::Stats(Stats {
                running: r.u32()?,
                suspended: r.u32()?,
                ended: r.u32()?,
                templates: r.u32()?,
                snapshot_bytes: r.u64()?,
                memory_total: r.u64()?,
                memory_free: r.u64()?,
            }),
            6 => Body::Grants(r.list(|r| {
                let (id, holder) = (r.u32()?, r.u32()?);
                let object = match r.u8()? {
                    0 => Held::Cell(r.u32()?),
                    1 => Held::Endpoint(r.u32()?),
                    2 => Held::Accel(r.u32()?),
                    3 => Held::Volume(r.u32()?),
                    _ => return Err(Error::Malformed),
                };
                let rights = r.u16()?;
                if rights & !object.rights() != 0 {
                    return Err(Error::Malformed);
                }
                Ok(GrantInfo {
                    id,
                    holder,
                    object,
                    rights,
                    label: r.bytes()?,
                    grantor: r.u32()?,
                    parent: if r.flag()? { Some(r.u32()?) } else { None },
                })
            })?),
            7 => Body::Approvals(r.list(|r| Ok((r.u32()?, cell::Approval::read(r)?)))?),
            9 => Body::Accels(r.list(|r| {
                Ok(AccelInfo {
                    id: r.u32()?,
                    name: r.bytes()?,
                    models: r.u32()?,
                    budget: r.accel_budget()?,
                    held: r.list(|r| {
                        Ok(AccelUse {
                            grant: r.u32()?,
                            holder: r.u32()?,
                            domain: r.u32()?,
                            budget: r.accel_budget()?,
                            sessions: r.u32()?,
                        })
                    })?,
                })
            })?),
            10 => Body::Modules(r.list(|r| {
                Ok(ModuleInfo {
                    name: r.bytes()?,
                    version: r.bytes()?,
                    digest: {
                        let mut d = [0; 64];
                        d.copy_from_slice(r.take(64)?);
                        d
                    },
                    unsigned: r.flag()?,
                    template: r.u32()?,
                    children: r.list(Reader::u32)?,
                })
            })?),
            11 => Body::ModuleRequests(r.list(|r| {
                Ok(ModuleRequest {
                    id: r.u32()?,
                    cell: r.u32()?,
                    lockfile: r.bytes()?,
                })
            })?),
            12 if outer => {
                let (next, end, left_out) = (r.u32()?, r.u32()?, r.u32()?);
                let body = Self::read(r, false)?;
                if !matches!(
                    body,
                    Body::List(_) | Body::Grants(_) | Body::Approvals(_) | Body::Usage(_)
                ) {
                    return Err(Error::Malformed);
                }
                Body::Part {
                    next,
                    end,
                    left_out,
                    body: alloc::boxed::Box::new(body),
                }
            }
            13 => Body::Signaled {
                sent: r.list(Reader::u32)?,
                pending: r.list(Reader::u32)?,
            },
            tag @ (14 | 17) => Body::Volumes(r.list(|r| {
                Ok(VolumeInfo {
                    name: r.bytes()?,
                    shape: r.volume_shape()?,
                    held: if r.flag()? { Some(r.u32()?) } else { None },
                    room: match tag == 17 && r.flag()? {
                        true => Some(VolumeRoom {
                            blocks: r.u32()?,
                            files: r.u32()?,
                            used: match r.flag()? {
                                true => Some((r.u32()?, r.u32()?)),
                                false => None,
                            },
                        }),
                        false => None,
                    },
                })
            })?),
            15 => Body::Newer {
                cells: r.list(Reader::u32)?,
                volumes: r.volumes(Reader::bytes)?,
            },
            16 => Body::Usage(r.list(UsageInfo::read)?),
            18 if r.1 => Body::Files {
                more: r.flag()?,
                rows: r.list(|r| {
                    Ok(FileInfo {
                        name: r.bytes()?,
                        kind: match r.u8()? {
                            0 => FileKind::File(r.u64()?),
                            1 => FileKind::Dir,
                            2 => FileKind::Link,
                            3 => FileKind::Other,
                            4 => FileKind::Mount,
                            _ => return Err(Error::Malformed),
                        },
                    })
                })?,
            },
            19 if r.1 => Body::File {
                size: r.u64()?,
                data: r.bytes()?,
            },
            _ => return Err(Error::Malformed),
        })
    }
}

/// A message, kernel to host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// The kernel serves requests (identifier 0).
    Hello { version: u8 },
    /// A request succeeded in `ns` nanoseconds.
    Done { ns: u64, body: Body },
    /// A request failed after `ns` nanoseconds.
    Failed {
        ns: u64,
        error: Error,
        message: Vec<u8>,
    },
    /// Output of a cell, for an `output` request.
    Output { cell: u32, data: Vec<u8> },
    /// The cell of an `output` request ended; `signal`, the signal that
    /// ended it, if one did (version 10: one more byte, never in 9).
    Ended {
        cell: u32,
        state: State,
        signal: Option<u8>,
    },
    /// An audit record (version 4, identifier 0), sent unasked.
    Audit(audit::Record),
    /// A piece of a published connection, from its cell; the connection's
    /// number is the message's identifier (design D4 of `publish-ports`).
    Bytes(Piece),
}

impl Message {
    /// The frame of this message, in the current version.
    pub fn encode(&self, id: u32) -> Vec<u8> {
        self.encode_as(VERSION, id)
    }

    /// The frame of this message in `version` (a relay keeps the version
    /// it read: a kernel of [`PREVIOUS`] sends nothing [`VERSION`] added).
    /// One that does not fit a frame goes out as a refusal: past
    /// [`MAX_PAYLOAD`] the host reads the payload as text, and what a cell
    /// put in it as frames.
    pub fn encode_as(&self, version: u8, id: u32) -> Vec<u8> {
        let mut w = Writer::default();
        let kind = match self {
            Message::Hello { version } => {
                w.u8(*version);
                kind::HELLO
            }
            Message::Done { ns, body } => {
                w.u64(*ns);
                body.write(&mut w);
                kind::DONE
            }
            Message::Failed { ns, error, message } => {
                w.u64(*ns).u8(error.code()).bytes(message);
                kind::FAILED
            }
            Message::Output { cell, data } => {
                w.u32(*cell).bytes(data);
                kind::OUTPUT_DATA
            }
            Message::Ended {
                cell,
                state,
                signal,
            } => {
                w.u32(*cell);
                state.write(&mut w);
                if let Some(sig) = *signal {
                    w.u8(sig);
                }
                kind::ENDED
            }
            Message::Audit(record) => {
                record.write(&mut w);
                kind::AUDIT
            }
            Message::Bytes(piece) => {
                piece.write(&mut w);
                kind::BYTES_BACK
            }
        };
        if w.0.len() > MAX_PAYLOAD {
            let ns = match self {
                Message::Done { ns, .. } | Message::Failed { ns, .. } => *ns,
                _ => 0,
            };
            return Message::Failed {
                ns,
                error: Error::TooLarge,
                message: b"the reply does not fit a frame".to_vec(),
            }
            .encode_as(version, id);
        }
        encode_frame_as(version, kind, id, &w.0)
    }

    /// The message a frame carries, in its version: a hello or a refusal
    /// of any version (so that the host can name a kernel it does not
    /// speak), anything else in [`VERSION`] or [`PREVIOUS`].
    pub fn decode(frame: &Frame) -> Result<Self, Error> {
        if frame.version != VERSION
            && frame.version != PREVIOUS
            && frame.kind != kind::HELLO
            && frame.kind != kind::FAILED
        {
            return Err(Error::Version);
        }
        let mut r = Reader(&frame.payload, frame.version == VERSION);
        let message = match frame.kind {
            kind::HELLO => Message::Hello { version: r.u8()? },
            kind::DONE => {
                let ns = r.u64()?;
                let body = Body::read(&mut r, true)?;
                Message::Done { ns, body }
            }
            kind::FAILED => Message::Failed {
                ns: r.u64()?,
                error: Error::from_code(r.u8()?).ok_or(Error::Malformed)?,
                message: r.bytes()?,
            },
            kind::OUTPUT_DATA => Message::Output {
                cell: r.u32()?,
                data: r.bytes()?,
            },
            kind::ENDED => Message::Ended {
                cell: r.u32()?,
                state: State::read(&mut r)?,
                signal: match r.0.is_empty() {
                    true => None,
                    false => Some(r.u8()?),
                },
            },
            kind::AUDIT => Message::Audit(audit::Record::read(&mut r)?),
            kind::BYTES_BACK => Message::Bytes(Piece::read(&mut r)?),
            _ => return Err(Error::UnknownKind),
        };
        r.end()?;
        Ok(message)
    }
}

#[cfg(test)]
mod tests;
