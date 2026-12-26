//! Frames between the kernel and the accelerator broker (design D3):
//!
//! ```text
//! 'R' 'A' version kind id:u32 domain:u32 length:u32 payload[length]
//! ```
//!
//! Numbers are little endian. The kernel sends requests and the broker
//! answers each with replies carrying its identifier. `domain` is the
//! domain of the cell the kernel acts for: the broker sees domains, never
//! identities a cell chose. Everything read is checked: decoding never
//! panics and never allocates more than the bytes it was given, since a
//! broker is outside the VM (spec `accelerators`, "A broker sends
//! garbage"). Version 2 adds `Fork` and its `Forked` (design D6); version
//! 3 adds `Export`, its `Exported` and `Import`, which move a session's KV
//! state out of the broker and back as engine-neutral blocks (design D7,
//! task 2.5): a saved cell resumes its sessions on another broker of the
//! same model without prefilling them again. Version 4 puts a turn's tokens
//! in its `Generate`, which happens whole or not at all, and adds the
//! failure `Unavailable` (design D5 of `broker-provider-calls`). Version 5
//! starts every connection with `Hello`, `Challenge` and `Prove`, before
//! which nothing else is taken (change `authenticate-broker-link`).

use crate::greet::{NONCE_LEN, PROOF_LEN};
use crate::kv::{self, KvBlock};
use crate::{Budget, Fingerprint, Layout, Rights};
use alloc::vec::Vec;

/// The protocol's version, in every frame.
pub const VERSION: u8 = 5;
/// The bytes every frame starts with.
pub const MAGIC: [u8; 2] = *b"RA";
/// Bytes of a frame before its payload.
pub const HEADER_LEN: usize = 16;
/// Largest payload a frame may carry.
pub const MAX_PAYLOAD: usize = 1 << 20;
/// Bytes of an `Exported` payload besides its block (an `Import`'s take
/// one fewer).
const BLOCK_FRAME_LEN: usize = 9;
/// Bytes of the longest encoded block an `Import` carries.
pub const BLOCK_MAX: usize = MAX_PAYLOAD - BLOCK_FRAME_LEN;
/// Most tokens an `Append` or a `Tokens` reply carries: besides them, their
/// session, their count and `done`.
pub const TOKENS_MAX: usize = (MAX_PAYLOAD - 9) / 4;
/// Bytes of a `Hello` frame, and of a `Prove` frame.
pub const GREETING_LEN: usize = HEADER_LEN + PROOF_LEN;
/// Bytes of a `Challenge` frame.
pub const CHALLENGE_LEN: usize = HEADER_LEN + NONCE_LEN + PROOF_LEN;
const _: () = assert!(2 * NONCE_LEN == PROOF_LEN);

/// Most tokens of a block in `layout` whose `Exported` or `Import` frame
/// fits [`MAX_PAYLOAD`] (at least 1, at most [`kv::MAX_TOKENS`]); `None`
/// if not even one token's fits, or the layout has no whole rows.
pub fn block_tokens(layout: &Layout) -> Option<usize> {
    let token = kv::data_bytes(layout, 1)?.checked_add(4)?;
    let room = MAX_PAYLOAD - BLOCK_FRAME_LEN - kv::HEADER_LEN;
    Some((room / token).min(kv::MAX_TOKENS)).filter(|&n| n > 0)
}

/// `block` cut into blocks whose frames fit [`MAX_PAYLOAD`], in order: the
/// `Exported` replies of a session's KV state (one block, empty if the
/// session holds no token). `None` if the block is not whole or a single
/// token's frame would not fit.
pub fn export_blocks(block: &KvBlock) -> Option<Vec<KvBlock>> {
    let mut blocks = block.split(block_tokens(&block.layout)?)?;
    if blocks.is_empty() {
        blocks.push(block.clone());
    }
    Some(blocks)
}

/// Why a frame could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Fewer bytes than the header and its length say.
    Short,
    /// Not a frame of this protocol, or of another version.
    Foreign,
    /// Longer than [`MAX_PAYLOAD`].
    TooLong,
    /// An unknown kind, or a payload that does not fit its kind.
    Malformed,
}

/// What every frame carries besides its kind and payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// The request's identifier, chosen by the kernel.
    pub id: u32,
    /// The domain of the cell the kernel acts for.
    pub domain: u32,
}

/// Sampling of a `Generate` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    /// Most tokens to generate.
    pub max: u32,
    /// Temperature in thousandths (0: greedy).
    pub temperature: u32,
    /// Seed of the sampler, so a run can be repeated.
    pub seed: u64,
}

/// Kernel to broker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// The first frame of a connection: the number the kernel made at its
    /// boot and a fresh one ([`Greeting`](crate::greet::Greeting)).
    Hello {
        boot: [u8; NONCE_LEN],
        nonce: [u8; NONCE_LEN],
    },
    /// The kernel's proof, once the broker's was right; not answered.
    Prove { proof: [u8; PROOF_LEN] },
    /// Opens a session on a model with the rights and the budget the
    /// kernel carved for it.
    Open {
        model: Fingerprint,
        rights: Rights,
        budget: Budget,
    },
    /// Appends tokens to a session's context.
    Append { session: u32, tokens: Vec<u32> },
    /// A turn: appends its tokens, then generates after them. One that
    /// fails leaves the session's context as it was.
    Generate {
        session: u32,
        tokens: Vec<u32>,
        params: Params,
    },
    /// Ends a session: the broker frees what it holds for it.
    Close { session: u32 },
    /// Forks a session (design D6): a new session of the same domain, with
    /// its rights and budget, that continues from the same tokens and
    /// shares or copies the KV already computed.
    Fork { session: u32 },
    /// Asks for a session's KV state (design D7): the broker answers with
    /// `Exported` replies, one KV block each, in order, the last `done`.
    Export { session: u32 },
    /// Appends a KV block (the bytes of a [`KvBlock`], as `Exported` gave
    /// them, of the session's model and starting where its context ends)
    /// to a session's context without prefilling it; answered with a
    /// `Charge`, as an `Append` is.
    Import { session: u32, block: Vec<u8> },
}

/// Why the broker refused or ended a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Failure {
    /// No model with that fingerprint.
    NoModel = 1,
    /// The request would take more than the session's budget.
    OverBudget = 2,
    /// No such session.
    NoSession = 3,
    /// The device is gone.
    DeviceLost = 4,
    /// The device's memory is full.
    OutOfMemory = 5,
    /// The request was not valid for the session.
    Refused = 6,
    /// No answer this time: the same request may work later, and the
    /// session goes on.
    Unavailable = 7,
}

/// Broker to kernel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// To a `Hello`: the broker's fresh number and its proof.
    Challenge {
        nonce: [u8; NONCE_LEN],
        proof: [u8; PROOF_LEN],
    },
    /// A session was opened.
    Opened { session: u32 },
    /// Tokens generated; `done` with the last of a `Generate`.
    Tokens {
        session: u32,
        done: bool,
        tokens: Vec<u32>,
    },
    /// What a session holds and used on the device, for the kernel's
    /// accounts.
    Charge {
        session: u32,
        mem: u64,
        time_us: u64,
    },
    /// A session was closed.
    Closed { session: u32 },
    /// A `Fork` made `session`; `prefilled` tokens were computed again to
    /// make it (0 when the KV was shared, copied or imported).
    Forked { session: u32, prefilled: u64 },
    /// One block of a session's KV state, the bytes of a [`KvBlock`];
    /// `done` with the last block an `Export` gets.
    Exported {
        session: u32,
        done: bool,
        block: Vec<u8>,
    },
    /// A request failed, or a session ended.
    Failed { session: u32, failure: Failure },
}

mod kind {
    pub const OPEN: u8 = 0x01;
    pub const APPEND: u8 = 0x02;
    pub const GENERATE: u8 = 0x03;
    pub const CLOSE: u8 = 0x04;
    pub const FORK: u8 = 0x05;
    pub const EXPORT: u8 = 0x06;
    pub const IMPORT: u8 = 0x07;
    pub const HELLO: u8 = 0x08;
    pub const PROVE: u8 = 0x09;
    pub const OPENED: u8 = 0x81;
    pub const TOKENS: u8 = 0x82;
    pub const CHARGE: u8 = 0x83;
    pub const CLOSED: u8 = 0x84;
    pub const FAILED: u8 = 0x85;
    pub const FORKED: u8 = 0x86;
    pub const EXPORTED: u8 = 0x87;
    pub const CHALLENGE: u8 = 0x88;
}

impl Request {
    /// Appends the frame of this request to `out`.
    pub fn encode(&self, header: Header, out: &mut Vec<u8>) {
        let mut p = Writer(Vec::new());
        let kind = match self {
            Request::Open {
                model,
                rights,
                budget,
            } => {
                p.bytes(model).u8(rights.bits()).budget(budget);
                kind::OPEN
            }
            Request::Append { session, tokens } => {
                p.u32(*session).tokens(tokens);
                kind::APPEND
            }
            Request::Generate {
                session,
                tokens,
                params,
            } => {
                p.u32(*session)
                    .u32(params.max)
                    .u32(params.temperature)
                    .u64(params.seed)
                    .tokens(tokens);
                kind::GENERATE
            }
            Request::Close { session } => {
                p.u32(*session);
                kind::CLOSE
            }
            Request::Fork { session } => {
                p.u32(*session);
                kind::FORK
            }
            Request::Export { session } => {
                p.u32(*session);
                kind::EXPORT
            }
            Request::Import { session, block } => {
                p.u32(*session).blob(block);
                kind::IMPORT
            }
            Request::Hello { boot, nonce } => {
                p.bytes(boot).bytes(nonce);
                kind::HELLO
            }
            Request::Prove { proof } => {
                p.bytes(proof);
                kind::PROVE
            }
        };
        frame(kind, header, &p.0, out);
    }

    /// Decodes the frame at the start of `bytes`: the request, its header
    /// and the bytes it took.
    pub fn decode(bytes: &[u8]) -> Result<(Header, Self, usize), Error> {
        let (kind, header, payload, used) = unframe(bytes)?;
        let mut r = Reader(payload);
        let request = match kind {
            kind::OPEN => Request::Open {
                model: r.array()?,
                rights: Rights::from_bits(r.u8()?).ok_or(Error::Malformed)?,
                budget: r.budget()?,
            },
            kind::APPEND => Request::Append {
                session: r.u32()?,
                tokens: r.tokens()?,
            },
            kind::GENERATE => Request::Generate {
                session: r.u32()?,
                params: Params {
                    max: r.u32()?,
                    temperature: r.u32()?,
                    seed: r.u64()?,
                },
                tokens: r.tokens()?,
            },
            kind::CLOSE => Request::Close { session: r.u32()? },
            kind::FORK => Request::Fork { session: r.u32()? },
            kind::EXPORT => Request::Export { session: r.u32()? },
            kind::IMPORT => Request::Import {
                session: r.u32()?,
                block: r.blob()?,
            },
            kind::HELLO => Request::Hello {
                boot: r.array()?,
                nonce: r.array()?,
            },
            kind::PROVE => Request::Prove { proof: r.array()? },
            _ => return Err(Error::Malformed),
        };
        r.end()?;
        Ok((header, request, used))
    }
}

impl Reply {
    /// Appends the frame of this reply to `out`.
    pub fn encode(&self, header: Header, out: &mut Vec<u8>) {
        let mut p = Writer(Vec::new());
        let kind = match self {
            Reply::Opened { session } => {
                p.u32(*session);
                kind::OPENED
            }
            Reply::Tokens {
                session,
                done,
                tokens,
            } => {
                p.u32(*session).u8(u8::from(*done)).tokens(tokens);
                kind::TOKENS
            }
            Reply::Charge {
                session,
                mem,
                time_us,
            } => {
                p.u32(*session).u64(*mem).u64(*time_us);
                kind::CHARGE
            }
            Reply::Closed { session } => {
                p.u32(*session);
                kind::CLOSED
            }
            Reply::Failed { session, failure } => {
                p.u32(*session).u16(*failure as u16);
                kind::FAILED
            }
            Reply::Forked { session, prefilled } => {
                p.u32(*session).u64(*prefilled);
                kind::FORKED
            }
            Reply::Exported {
                session,
                done,
                block,
            } => {
                p.u32(*session).u8(u8::from(*done)).blob(block);
                kind::EXPORTED
            }
            Reply::Challenge { nonce, proof } => {
                p.bytes(nonce).bytes(proof);
                kind::CHALLENGE
            }
        };
        frame(kind, header, &p.0, out);
    }

    /// Decodes the frame at the start of `bytes`: the reply, its header
    /// and the bytes it took.
    pub fn decode(bytes: &[u8]) -> Result<(Header, Self, usize), Error> {
        let (kind, header, payload, used) = unframe(bytes)?;
        let mut r = Reader(payload);
        let reply = match kind {
            kind::OPENED => Reply::Opened { session: r.u32()? },
            kind::TOKENS => Reply::Tokens {
                session: r.u32()?,
                done: r.flag()?,
                tokens: r.tokens()?,
            },
            kind::CHARGE => Reply::Charge {
                session: r.u32()?,
                mem: r.u64()?,
                time_us: r.u64()?,
            },
            kind::CLOSED => Reply::Closed { session: r.u32()? },
            kind::FORKED => Reply::Forked {
                session: r.u32()?,
                prefilled: r.u64()?,
            },
            kind::EXPORTED => Reply::Exported {
                session: r.u32()?,
                done: r.flag()?,
                block: r.blob()?,
            },
            kind::CHALLENGE => Reply::Challenge {
                nonce: r.array()?,
                proof: r.array()?,
            },
            kind::FAILED => Reply::Failed {
                session: r.u32()?,
                failure: match r.u16()? {
                    1 => Failure::NoModel,
                    2 => Failure::OverBudget,
                    3 => Failure::NoSession,
                    4 => Failure::DeviceLost,
                    5 => Failure::OutOfMemory,
                    6 => Failure::Refused,
                    7 => Failure::Unavailable,
                    _ => return Err(Error::Malformed),
                },
            },
            _ => return Err(Error::Malformed),
        };
        r.end()?;
        Ok((header, reply, used))
    }
}

fn frame(kind: u8, header: Header, payload: &[u8], out: &mut Vec<u8>) {
    assert!(payload.len() <= MAX_PAYLOAD, "frame payload too long");
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&[VERSION, kind]);
    out.extend_from_slice(&header.id.to_le_bytes());
    out.extend_from_slice(&header.domain.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
}

/// The kind, header and payload of the frame at the start of `bytes`, and
/// the bytes it takes.
fn unframe(bytes: &[u8]) -> Result<(u8, Header, &[u8], usize), Error> {
    let mut r = Reader(bytes);
    let head = r.take(HEADER_LEN).map_err(|_| Error::Short)?;
    if head[..2] != MAGIC || head[2] != VERSION {
        return Err(Error::Foreign);
    }
    let mut h = Reader(&head[4..]);
    let header = Header {
        id: h.u32()?,
        domain: h.u32()?,
    };
    let len = h.u32()? as usize;
    if len > MAX_PAYLOAD {
        return Err(Error::TooLong);
    }
    let payload = r.take(len).map_err(|_| Error::Short)?;
    Ok((head[3], header, payload, HEADER_LEN + len))
}

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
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
    fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
    fn budget(&mut self, b: &Budget) -> &mut Self {
        self.u64(b.mem).u64(b.kv_host).u32(b.time).u32(b.sessions)
    }
    fn blob(&mut self, b: &[u8]) -> &mut Self {
        self.u32(b.len() as u32).bytes(b)
    }
    fn tokens(&mut self, t: &[u32]) -> &mut Self {
        self.u32(t.len() as u32);
        for &x in t {
            self.u32(x);
        }
        self
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.0.len() < n {
            return Err(Error::Malformed);
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut a = [0; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn budget(&mut self) -> Result<Budget, Error> {
        Ok(Budget {
            mem: self.u64()?,
            kv_host: self.u64()?,
            time: self.u32()?,
            sessions: self.u32()?,
        })
    }
    fn flag(&mut self) -> Result<bool, Error> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Malformed),
        }
    }
    /// A length, then that many bytes, checked against the bytes left.
    fn blob(&mut self) -> Result<Vec<u8>, Error> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    /// A count, then that many tokens: the count is checked against the
    /// bytes left before anything is allocated.
    fn tokens(&mut self) -> Result<Vec<u32>, Error> {
        let n = self.u32()? as usize;
        let bytes = self.take(n.checked_mul(4).ok_or(Error::Malformed)?)?;
        Ok(bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect())
    }
    /// Nothing may follow a payload's last field.
    fn end(&self) -> Result<(), Error> {
        match self.0.is_empty() {
            true => Ok(()),
            false => Err(Error::Malformed),
        }
    }
}
