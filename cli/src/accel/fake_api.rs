//! A fake hosted-model API for the gateway's tests (design D8): an
//! OpenAI-compatible `/v1/chat/completions` endpoint with a prefix cache
//! like a provider's. Cached prefixes end on message boundaries (only on
//! the messages marked with `cache_control` when a request marks some,
//! as explicit breakpoints are), are kept per `prompt_cache_key`, and live for their `prompt_cache_retention`
//! on a clock the test moves by hand. A hit refreshes the lifetime, as
//! providers do. Its answers are deterministic and count bytes as tokens.

use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// What the fake holds and what it saw.
#[derive(Debug, Default)]
pub struct State {
    key: String,
    model: String,
    /// Seconds on the fake's clock.
    pub now: u64,
    /// (cache key, prefix) to the second it expires.
    cache: HashMap<(String, String), u64>,
    /// Requests that wrote a prefix into the cache.
    pub writes: u32,
    /// Requests that read a prefix from the cache.
    pub reads: u32,
    /// The cache keys requests carried.
    pub keys: BTreeSet<String>,
    /// Every `Authorization` header received.
    pub auth: Vec<String>,
}

/// Starts the fake on a free local port for `model`, taking API key
/// `key`; its `http://` URL and its state.
pub fn start(key: &str, model: &str) -> (String, Arc<Mutex<State>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(Mutex::new(State {
        key: key.into(),
        model: model.into(),
        ..State::default()
    }));
    let shared = Arc::clone(&state);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            serve(stream, &shared);
        }
    });
    (url, state)
}

fn serve(mut stream: TcpStream, state: &Mutex<State>) {
    let mut buf = Vec::new();
    let mut chunk = [0; 4096];
    let (head, body) = loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(0);
            if buf.len() >= end + 4 + length {
                break (head, buf[end + 4..end + 4 + length].to_vec());
            }
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let (status, reply) = state.lock().unwrap().answer(&head, &body);
    let reply = reply.to_string();
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{reply}",
            reply.len()
        )
        .as_bytes(),
    );
}

fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl State {
    fn answer(&mut self, head: &str, body: &[u8]) -> (u16, Value) {
        let auth = head
            .lines()
            .find_map(|l| l.strip_prefix("Authorization: "))
            .unwrap_or_default()
            .to_string();
        self.auth.push(auth.clone());
        if auth != format!("Bearer {}", self.key) {
            return (401, json!({"error": "bad key"}));
        }
        let Ok(request) = serde_json::from_slice::<Value>(body) else {
            return (400, json!({"error": "not JSON"}));
        };
        if request["model"] != self.model {
            return (404, json!({"error": "no such model"}));
        }
        let lifetime = match request["prompt_cache_retention"].as_str() {
            None | Some("in_memory") => 300,
            Some("24h") => 86_400,
            Some(_) => return (400, json!({"error": "bad retention"})),
        };
        let key = request["prompt_cache_key"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.keys.insert(key.clone());
        // The prompt's prefixes that end on a message boundary, or on a
        // marked one if any is.
        let messages = request["messages"].as_array().cloned().unwrap_or_default();
        let marked = messages.iter().any(|m| m.get("cache_control").is_some());
        let mut prefixes = Vec::new();
        let mut prompt = String::new();
        for m in &messages {
            prompt.push_str(m["role"].as_str().unwrap_or_default());
            prompt.push('\0');
            prompt.push_str(m["content"].as_str().unwrap_or_default());
            prompt.push('\0');
            if !marked || m.get("cache_control").is_some() {
                prefixes.push(prompt.clone());
            }
        }
        let now = self.now;
        let hit = prefixes
            .iter()
            .rev()
            .find(|p| {
                self.cache
                    .get(&(key.clone(), (*p).clone()))
                    .is_some_and(|&e| e > now)
            })
            .cloned();
        let cached = hit.as_ref().map_or(0, String::len);
        if let Some(p) = hit {
            self.reads += 1;
            self.cache.insert((key.clone(), p), now + lifetime);
        }
        let mut wrote = false;
        for p in prefixes.into_iter().filter(|p| p.len() > cached) {
            wrote = true;
            self.cache.insert((key.clone(), p), now + lifetime);
        }
        if wrote {
            self.writes += 1;
        }
        let max = request["max_tokens"].as_u64().unwrap_or(16) as usize;
        let text: String = format!("answer {:016x}.", hash(&prompt))
            .chars()
            .take(max)
            .collect();
        (
            200,
            json!({
                "choices": [{"message": {"role": "assistant", "content": text}}],
                "usage": {
                    "prompt_tokens": prompt.len(),
                    "completion_tokens": text.len(),
                    "prompt_tokens_details": {"cached_tokens": cached},
                },
            }),
        )
    }
}
