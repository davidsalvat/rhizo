//! A fake hosted-model API for the gateway's tests (design D8 of
//! `add-accelerators`): an OpenAI-compatible `/v1/chat/completions`
//! endpoint with a prefix cache like a provider's. Cached prefixes end on message boundaries (only on
//! the messages marked with `cache_control` when a request marks some,
//! as explicit breakpoints are), are kept per `prompt_cache_key`, and live for their `prompt_cache_retention`
//! on a clock the test moves by hand. A hit refreshes the lifetime, as
//! providers do. Its answers are deterministic and count bytes as tokens.
//!
//! `GET /counts` gives its counts as one line, `writes=W reads=R keys=K`
//! (requests that wrote a prefix, requests that read one, cache keys
//! seen): what the in-kernel `ten_forks_one_cache_write` reads through the
//! network card, as the broker's tests read [`State`]. With
//! `?containing=TEXT`, only of the requests whose first message contains
//! `TEXT`: several kernels' tests share one fake, each with a prompt of
//! its own.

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
    /// Each answered request's first message, cache key, and whether it
    /// wrote and read a prefix.
    log: Vec<(String, String, bool, bool)>,
    /// The next requests are answered with these statuses instead.
    pub failing: Vec<u16>,
    /// Requests whose body contains this text wait until it is cleared.
    pub hold: Option<String>,
    /// Requests that wait so.
    pub held: usize,
}

/// Starts the fake on a free port of `addr` for `model`, taking API key
/// `key`, for as long as this process lives; its `http://` URL and its
/// state.
pub fn start(addr: &str, key: &str, model: &str) -> Result<(String, Arc<Mutex<State>>), String> {
    let listener = TcpListener::bind((addr, 0))
        .map_err(|e| format!("cannot start a fake API server on {addr}: {e}"))?;
    let url = format!(
        "http://{}",
        listener.local_addr().map_err(|e| e.to_string())?
    );
    let state = Arc::new(Mutex::new(State {
        key: key.into(),
        model: model.into(),
        ..State::default()
    }));
    let shared = Arc::clone(&state);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || serve(stream, &shared));
        }
    });
    Ok((url, state))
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
    let text = String::from_utf8_lossy(&body);
    let mut waits = false;
    let mut state = loop {
        let Ok(mut state) = state.lock() else {
            return;
        };
        if !state.hold.as_ref().is_some_and(|h| text.contains(h)) {
            state.held -= usize::from(waits);
            break state;
        }
        state.held += usize::from(!waits);
        waits = true;
        drop(state);
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    let path = head.split(' ').nth(1).unwrap_or_default();
    let (status, kind, reply) = if let Some(query) = path.strip_prefix("/counts") {
        let containing = query.strip_prefix("?containing=").unwrap_or_default();
        (200, "text/plain", state.counts(containing))
    } else {
        let (status, reply) = state.answer(&head, &body);
        (status, "application/json", reply.to_string())
    };
    drop(state);
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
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
    /// The counts of the requests whose first message contains `text`.
    fn counts(&self, text: &str) -> String {
        let log = self.log.iter().filter(|r| r.0.contains(text));
        let (mut writes, mut reads, mut keys) = (0, 0, BTreeSet::new());
        for (_, key, wrote, read) in log {
            writes += u32::from(*wrote);
            reads += u32::from(*read);
            keys.insert(key);
        }
        format!("writes={writes} reads={reads} keys={}\n", keys.len())
    }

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
        if !self.failing.is_empty() {
            return (self.failing.remove(0), json!({"error": "a test asked"}));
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
        let first = messages
            .first()
            .map_or("", |m| m["content"].as_str().unwrap_or_default());
        self.log.push((first.to_string(), key, wrote, cached > 0));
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

#[cfg(test)]
mod tests {
    use super::*;

    /// One request on a connection of its own; the response's body.
    fn exchange(url: &str, request: &str) -> String {
        let mut stream = TcpStream::connect(url.strip_prefix("http://").unwrap()).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        reply.split_once("\r\n\r\n").unwrap().1.to_string()
    }

    fn chat(url: &str, key: &str, text: &str) -> String {
        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": text}],
            "prompt_cache_key": key,
        })
        .to_string();
        exchange(
            url,
            &format!(
                "POST /v1/chat/completions HTTP/1.1\r\nAuthorization: Bearer k\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    }

    #[test]
    fn fake_api_gives_its_counts() {
        let (url, state) = start("127.0.0.1", "k", "m").unwrap();
        let counts = || exchange(&url, "GET /counts HTTP/1.1\r\n\r\n");
        assert_eq!(counts(), "writes=0 reads=0 keys=0\n");
        assert!(chat(&url, "a", "hello").contains("answer "));
        chat(&url, "a", "hello");
        chat(&url, "b", "hello");
        assert_eq!(counts(), "writes=2 reads=1 keys=2\n");
        chat(&url, "a", "other");
        assert_eq!(
            exchange(&url, "GET /counts?containing=hel HTTP/1.1\r\n\r\n"),
            "writes=2 reads=1 keys=2\n",
            "only the requests about `hel`"
        );
        let st = state.lock().unwrap();
        assert_eq!((st.writes, st.reads, st.keys.len()), (3, 1, 2));
    }
}
