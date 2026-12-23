//! The `llama` engine: a `llama-server` (llama.cpp, MIT; a separate
//! program, never linked) reached over HTTP on the host. The broker keeps
//! each session's tokens; `Generate` sends the whole context with
//! `cache_prompt`, so the server computes only what its prompt cache does
//! not hold, and reports how many tokens it prefilled (`timings.prompt_n`).

use super::gguf::Model;
use super::{Engine, Owner, http};
use rhizo_accel::Fingerprint;
use rhizo_accel::frame::{Failure, Params};
use serde_json::json;
use std::collections::HashMap;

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
        Ok(Self {
            address: http::address(url)?,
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
}

impl Engine for Llama {
    fn model(&self) -> Fingerprint {
        self.model.fingerprint
    }

    fn kv_bytes(&self) -> u64 {
        self.model.kv_bytes()
    }

    fn open(&mut self, _owner: Owner) -> Result<u32, Failure> {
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

    fn generate(
        &mut self,
        session: u32,
        tokens: &[u32],
        params: Params,
    ) -> Result<(Vec<u32>, u64), Failure> {
        let context = self.sessions.get(&session).ok_or(Failure::NoSession)?;
        let mut context = context.clone();
        context.extend_from_slice(tokens);
        if context.is_empty() {
            return Err(Failure::Refused);
        }
        let reply = http::post(
            &self.address,
            "/completion",
            None,
            &json!({
                "prompt": context,
                "n_predict": params.max,
                "temperature": f64::from(params.temperature) / 1000.0,
                "seed": params.seed,
                "cache_prompt": true,
                "return_tokens": true,
            }),
        )
        .map_err(|e| match e {
            http::Error::Status(400..=499) => Failure::Refused,
            _ => Failure::DeviceLost,
        })?;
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
        context.extend_from_slice(&tokens);
        self.sessions.insert(session, context);
        Ok((tokens, (ms * 1000.0) as u64))
    }

    fn close(&mut self, session: u32) -> Result<(), Failure> {
        self.sessions
            .remove(&session)
            .map(|_| ())
            .ok_or(Failure::NoSession)
    }

    /// The copy's context is the source's tokens: the server's prompt
    /// cache holds their KV, which the copy's next request reuses as a
    /// sequence copy would, computing only what follows.
    fn fork(&mut self, session: u32) -> Result<(u32, u64), Failure> {
        let context = self
            .sessions
            .get(&session)
            .ok_or(Failure::NoSession)?
            .clone();
        let id = self.next;
        self.next += 1;
        self.sessions.insert(id, context);
        Ok((id, 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
