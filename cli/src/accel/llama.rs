//! The `llama` engine: a `llama-server` (llama.cpp, MIT; a separate
//! program, never linked) reached over HTTP on the host. The broker keeps
//! each session's tokens; `Generate` sends the whole context with
//! `cache_prompt`, so the server computes only what its prompt cache does
//! not hold, and reports how many tokens it prefilled (`timings.prompt_n`).
//!
//! HTTP/1.1 is written by hand over a TCP stream (one request per
//! connection, `Content-Length` bodies): the server is local, and this
//! needs no new dependency.

use super::Engine;
use super::gguf::Model;
use rhizo_accel::Fingerprint;
use rhizo_accel::frame::{Failure, Params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// How long one request to the server may take.
const TIMEOUT: Duration = Duration::from_secs(120);

/// A `llama-server` serving [`Model`].
#[derive(Debug)]
pub struct Llama {
    /// `host:port` of the server.
    address: String,
    model: Model,
    sessions: HashMap<u32, Vec<u32>>,
    next: u32,
    prefilled: u64,
}

impl Llama {
    /// The engine for the server at `url` (`http://host:port`), which
    /// serves `model`.
    pub fn new(url: &str, model: Model) -> Result<Self, String> {
        let address = url
            .strip_prefix("http://")
            .ok_or_else(|| format!("{url}: only http://host:port is supported"))?
            .trim_end_matches('/')
            .to_string();
        Ok(Self {
            address,
            model,
            sessions: HashMap::new(),
            next: 1,
            prefilled: 0,
        })
    }

    /// Tokens the server prefilled for this engine's sessions.
    #[cfg(test)]
    pub fn prefilled(&self) -> u64 {
        self.prefilled
    }

    /// POSTs `body` as JSON to `path`; the reply's JSON body.
    fn post(&self, path: &str, body: &Value) -> Result<Value, Failure> {
        let body = body.to_string();
        let mut stream = TcpStream::connect(&self.address).map_err(|_| Failure::DeviceLost)?;
        let _ = stream.set_read_timeout(Some(TIMEOUT));
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.address,
            body.len()
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|_| Failure::DeviceLost)?;
        let mut reply = Vec::new();
        stream
            .read_to_end(&mut reply)
            .map_err(|_| Failure::DeviceLost)?;
        let (status, body) = response(&reply).ok_or(Failure::DeviceLost)?;
        match status {
            200 => serde_json::from_slice(body).map_err(|_| Failure::DeviceLost),
            400..=499 => Err(Failure::Refused),
            _ => Err(Failure::DeviceLost),
        }
    }
}

/// The status and body of an HTTP/1.1 response with its body whole.
fn response(bytes: &[u8]) -> Option<(u16, &[u8])> {
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&bytes[..end]).ok()?;
    let status = head.split(' ').nth(1)?.parse().ok()?;
    Some((status, &bytes[end + 4..]))
}

impl Engine for Llama {
    fn model(&self) -> Fingerprint {
        self.model.fingerprint
    }

    fn kv_bytes(&self) -> u64 {
        self.model.kv_bytes()
    }

    fn open(&mut self) -> Result<u32, Failure> {
        let id = self.next;
        self.next += 1;
        self.sessions.insert(id, Vec::new());
        Ok(id)
    }

    fn append(&mut self, session: u32, tokens: &[u32]) -> Result<u64, Failure> {
        let context = self.sessions.get_mut(&session).ok_or(Failure::NoSession)?;
        context.extend_from_slice(tokens);
        Ok(0)
    }

    fn generate(&mut self, session: u32, params: Params) -> Result<(Vec<u32>, u64), Failure> {
        let context = self.sessions.get(&session).ok_or(Failure::NoSession)?;
        if context.is_empty() {
            return Err(Failure::Refused);
        }
        let reply = self.post(
            "/completion",
            &json!({
                "prompt": context,
                "n_predict": params.max,
                "temperature": f64::from(params.temperature) / 1000.0,
                "seed": params.seed,
                "cache_prompt": true,
                "return_tokens": true,
            }),
        )?;
        let tokens: Vec<u32> = reply["tokens"]
            .as_array()
            .ok_or(Failure::DeviceLost)?
            .iter()
            .map(|t| t.as_u64().and_then(|t| u32::try_from(t).ok()))
            .collect::<Option<_>>()
            .ok_or(Failure::DeviceLost)?;
        let timings = &reply["timings"];
        let ms = timings["prompt_ms"].as_f64().unwrap_or(0.0)
            + timings["predicted_ms"].as_f64().unwrap_or(0.0);
        self.prefilled += timings["prompt_n"].as_u64().ok_or(Failure::DeviceLost)?;
        if let Some(context) = self.sessions.get_mut(&session) {
            context.extend_from_slice(&tokens);
        }
        Ok((tokens, (ms * 1000.0) as u64))
    }

    fn close(&mut self, session: u32) -> Result<(), Failure> {
        self.sessions
            .remove(&session)
            .map(|_| ())
            .ok_or(Failure::NoSession)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accel_llama_reads_whole_responses() {
        let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(response(reply), Some((200, &b"{}"[..])));
        assert_eq!(
            response(b"HTTP/1.1 400 Bad Request\r\n\r\n"),
            Some((400, &b""[..]))
        );
        assert_eq!(response(b"HTTP/1.1 200 OK\r\n"), None);
        assert_eq!(response(b"garbage\r\n\r\n"), None);
    }

    #[test]
    fn accel_llama_takes_only_local_http() {
        let model = Model {
            fingerprint: [0; 32],
            layout: rhizo_accel::Layout {
                layers: 1,
                kv_heads: 1,
                head_dim: 1,
                dtype: rhizo_accel::Dtype::F16,
                rope_theta: 0,
            },
        };
        assert!(Llama::new("https://example.com", model).is_err());
        let engine = Llama::new("http://127.0.0.1:8080/", model).unwrap();
        assert_eq!(engine.address, "127.0.0.1:8080");
    }
}
