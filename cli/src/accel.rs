//! `rhizo accel serve`: the accelerator broker (designs D3 and D4 of
//! `add-accelerators`). It listens for the kernel's frames (`rhizo-accel`)
//! and runs them on an engine: `fake`, the deterministic engine of
//! `rhizo-hal`; `llama`, a `llama-server` it reaches over HTTP; or `api`,
//! a hosted model's API, which makes the broker the `model` gateway.
//!
//! The broker keeps each session's domain, rights and budget: a session is
//! reached only from the domain that opened it, generating needs `infer`,
//! and a session's keys and values never take more device memory than its
//! budget. What a session costs goes back to the kernel as a `Charge`.

pub mod api;
#[cfg(test)]
mod fake_api;
pub mod gguf;
mod http;
pub mod llama;

use rhizo_accel::frame::{self, Failure, Header, Params, Reply, Request};
use rhizo_accel::{Budget, Dtype, Fingerprint, Layout, Rights, preimage};
use rhizo_hal::testing::{FAKE_KV_BYTES, FakeAccelerator, FakeError};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// What runs a broker's sessions.
pub trait Engine: Send {
    /// The fingerprint of the model it serves.
    fn model(&self) -> Fingerprint;
    /// Device bytes the keys and values of one token take.
    fn kv_bytes(&self) -> u64;
    /// Opens an empty session for a cell of `domain`.
    fn open(&mut self, domain: u32) -> Result<u32, Failure>;
    /// Appends `tokens` to a session's context; the device time it took,
    /// in microseconds.
    fn append(&mut self, session: u32, tokens: &[u32]) -> Result<u64, Failure>;
    /// Generates after the context, and appends what it generated; the
    /// tokens and the device time.
    fn generate(&mut self, session: u32, params: Params) -> Result<(Vec<u32>, u64), Failure>;
    /// Ends a session.
    fn close(&mut self, session: u32) -> Result<(), Failure>;
    /// Forks a session (design D6): a new session with the same context,
    /// and the tokens computed again to make it.
    fn fork(&mut self, session: u32) -> Result<(u32, u64), Failure>;
}

/// The fake engine's model: no weights, a layout whose one token's keys
/// and values are [`FAKE_KV_BYTES`] bytes.
pub fn fake_model() -> Fingerprint {
    let nothing = crate::audit::sha256(b"rhizo fake model");
    let layout = Layout {
        layers: 1,
        kv_heads: 1,
        head_dim: 2,
        dtype: Dtype::F32,
        rope_theta: 0,
    };
    crate::audit::sha256(&preimage(&nothing, &nothing, &layout))
}

/// `rhizo-hal`'s deterministic engine: one microsecond of device time per
/// token computed.
#[derive(Debug)]
pub struct Fake(pub FakeAccelerator);

impl Fake {
    /// A fake engine with `mem` bytes of device memory.
    pub fn new(mem: u64) -> Self {
        Self(FakeAccelerator::new(vec![fake_model()], mem))
    }
}

fn failure(e: FakeError) -> Failure {
    match e {
        FakeError::NoModel => Failure::NoModel,
        FakeError::NoSession => Failure::NoSession,
        FakeError::OutOfMemory => Failure::OutOfMemory,
        FakeError::DeviceLost => Failure::DeviceLost,
        FakeError::Corrupt => Failure::Refused,
    }
}

impl Engine for Fake {
    fn model(&self) -> Fingerprint {
        fake_model()
    }
    fn kv_bytes(&self) -> u64 {
        FAKE_KV_BYTES as u64
    }
    fn open(&mut self, _domain: u32) -> Result<u32, Failure> {
        self.0.open(fake_model()).map_err(failure)
    }
    fn append(&mut self, session: u32, tokens: &[u32]) -> Result<u64, Failure> {
        self.0.append(session, tokens).map_err(failure)?;
        Ok(tokens.len() as u64)
    }
    fn generate(&mut self, session: u32, params: Params) -> Result<(Vec<u32>, u64), Failure> {
        let tokens = self.0.generate(session, params.max).map_err(failure)?;
        Ok((tokens, u64::from(params.max)))
    }
    fn close(&mut self, session: u32) -> Result<(), Failure> {
        self.0.close(session).map_err(failure)
    }
    /// Through export and import (design D6's fallback): the source's KV
    /// records restored into a new session, nothing prefilled again.
    fn fork(&mut self, session: u32) -> Result<(u32, u64), Failure> {
        let kv = self.0.kv(session).map_err(failure)?;
        let copy = self.0.restore(fake_model(), &kv).map_err(failure)?;
        Ok((copy, 0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Session {
    domain: u32,
    rights: Rights,
    budget: Budget,
    /// Tokens in its context.
    len: u64,
}

/// The broker's sessions on one engine.
#[derive(Debug)]
pub struct Broker<E> {
    pub engine: E,
    sessions: HashMap<u32, Session>,
}

impl<E: Engine> Broker<E> {
    pub fn new(engine: E) -> Self {
        Self {
            engine,
            sessions: HashMap::new(),
        }
    }

    /// The replies to `request` from `header.domain`.
    pub fn handle(&mut self, header: Header, request: Request) -> Vec<Reply> {
        let session = match &request {
            Request::Open { .. } => 0,
            Request::Append { session, .. }
            | Request::Generate { session, .. }
            | Request::Close { session }
            | Request::Fork { session } => *session,
        };
        match self.run(header.domain, request) {
            Ok(replies) => replies,
            Err(failure) => {
                if failure == Failure::DeviceLost {
                    // The engine's sessions went with its device.
                    self.sessions.clear();
                }
                vec![Reply::Failed { session, failure }]
            }
        }
    }

    fn run(&mut self, domain: u32, request: Request) -> Result<Vec<Reply>, Failure> {
        if let Request::Open {
            model,
            rights,
            budget,
        } = request
        {
            if model != self.engine.model() {
                return Err(Failure::NoModel);
            }
            let session = self.engine.open(domain)?;
            self.sessions.insert(
                session,
                Session {
                    domain,
                    rights,
                    budget,
                    len: 0,
                },
            );
            return Ok(vec![Reply::Opened { session }]);
        }
        let id = match &request {
            Request::Append { session, .. }
            | Request::Generate { session, .. }
            | Request::Close { session }
            | Request::Fork { session } => *session,
            Request::Open { .. } => return Err(Failure::Refused),
        };
        let held = *self
            .sessions
            .get(&id)
            .filter(|s| s.domain == domain)
            .ok_or(Failure::NoSession)?;
        let room = |more: u64| {
            let mem = (held.len + more).saturating_mul(self.engine.kv_bytes());
            if mem > held.budget.mem {
                Err(Failure::OverBudget)
            } else {
                Ok(())
            }
        };
        if !matches!(request, Request::Close { .. }) && !held.rights.contains(Rights::INFER) {
            return Err(Failure::Refused);
        }
        let (mut replies, time_us) = match request {
            Request::Append { tokens, .. } => {
                room(tokens.len() as u64)?;
                let time = self.engine.append(id, &tokens)?;
                self.grow(id, tokens.len());
                (Vec::new(), time)
            }
            Request::Generate { params, .. } => {
                room(u64::from(params.max))?;
                let (tokens, time) = self.engine.generate(id, params)?;
                self.grow(id, tokens.len());
                let done = Reply::Tokens {
                    session: id,
                    done: true,
                    tokens,
                };
                (vec![done], time)
            }
            Request::Fork { .. } => {
                // The copy has the source's context, rights and budget.
                let (copy, prefilled) = self.engine.fork(id)?;
                self.sessions.insert(copy, held);
                let forked = Reply::Forked {
                    session: copy,
                    prefilled,
                };
                return Ok(vec![forked]);
            }
            Request::Close { .. } | Request::Open { .. } => {
                self.engine.close(id)?;
                self.sessions.remove(&id);
                return Ok(vec![Reply::Closed { session: id }]);
            }
        };
        let len = self.sessions.get(&id).map_or(0, |s| s.len);
        replies.push(Reply::Charge {
            session: id,
            mem: len * self.engine.kv_bytes(),
            time_us,
        });
        Ok(replies)
    }

    fn grow(&mut self, id: u32, tokens: usize) {
        if let Some(s) = self.sessions.get_mut(&id) {
            s.len += tokens as u64;
        }
    }
}

/// Serves the broker on `listen` until the process ends: each connection
/// on a thread of its own, frames answered in order.
pub fn serve(listen: &str, engine: impl Engine + 'static) -> Result<(), String> {
    let listener =
        TcpListener::bind(listen).map_err(|e| format!("cannot listen on {listen}: {e}"))?;
    let model = engine.model();
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    println!("broker: model {} on {address}", hex(&model));
    run_listener(&listener, &Arc::new(Mutex::new(Broker::new(engine))));
    Ok(())
}

fn run_listener<E: Engine + 'static>(listener: &TcpListener, broker: &Arc<Mutex<Broker<E>>>) {
    for stream in listener.incoming().flatten() {
        let broker = Arc::clone(broker);
        std::thread::spawn(move || {
            if let Err(e) = connection(stream, &broker) {
                eprintln!("broker: connection closed: {e}");
            }
        });
    }
}

/// Answers the frames on one connection; a frame that does not decode
/// ends it.
fn connection<E: Engine>(mut stream: TcpStream, broker: &Mutex<Broker<E>>) -> Result<(), String> {
    // Each request's replies go out at once: with Nagle's algorithm, the
    // replies to a turn's second request (its `Generate`, after its
    // `Append`) waited for the peer's delayed acknowledgement of the
    // first, 40 ms (`accel.token_rtt_us`, task 1.6 of `add-accelerators`).
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    let (mut buf, mut chunk) = (Vec::new(), vec![0; 64 << 10]);
    loop {
        match Request::decode(&buf) {
            Ok((header, request, used)) => {
                buf.drain(..used);
                let replies = broker
                    .lock()
                    .map_err(|_| "broker poisoned")?
                    .handle(header, request);
                let mut out = Vec::new();
                for reply in replies {
                    reply.encode(header, &mut out);
                }
                stream.write_all(&out).map_err(|e| e.to_string())?;
            }
            Err(frame::Error::Short) => {
                let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
                if n == 0 {
                    return if buf.is_empty() {
                        Ok(())
                    } else {
                        Err("ended inside a frame".into())
                    };
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(e) => return Err(format!("bad frame: {e:?}")),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests;
