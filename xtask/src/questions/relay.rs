//! Between the agent and its model (design D1 of `measure-chat-answers`): it
//! passes requests and answers on, keeps them, and counts their tokens. It
//! puts other instructions in place of the agent's, and answers in the model's
//! place where a task's files are written or read, which the model never sees.

use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// How the part of the agent's system message starts and ends that says where
/// its tools run. All else are its instructions, before and after it.
const PLACE: [&str; 2] = ["Your tools run ", "and files in its own file system."];
/// What the model is told first when other instructions take their place.
const WHO: &str = "You are a helpful agent running inside an isolated Rhizo cell.";
/// The longest head of a request or an answer.
const HEAD: usize = 64 << 10;
/// The longest request or answer.
const BODY: usize = 64 << 20;

/// A request as the model got it, and what it answered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exchange {
    pub request: String,
    pub status: u16,
    pub answer: String,
    /// Tokens read and written, if the model's server counts them.
    pub tokens: Option<(u64, u64)>,
    /// From the request to the end of the answer.
    pub took: Duration,
}

#[derive(Debug, Default)]
struct State {
    /// The model's `HOST:PORT`.
    model: String,
    /// What the agent tells the model to do, `None` for its own words.
    words: Option<String>,
    /// The calls that answer the next message in the model's place.
    calls: Option<Vec<Value>>,
    /// The messages of the conversation that the relay answered.
    ours: Vec<Range<usize>>,
    results: Vec<String>,
    seen: Vec<Exchange>,
    wrong: Option<String>,
}

/// A relay that listens for as long as this process lives.
#[derive(Debug, Clone)]
pub struct Relay {
    pub port: u16,
    state: Arc<Mutex<State>>,
}

impl Relay {
    /// Starts one on the loopback address for the model at `model`, a
    /// `HOST:PORT`.
    pub fn start(model: &str) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let relay = Self {
            port: listener.local_addr()?.port(),
            state: Arc::new(Mutex::new(State {
                model: model.into(),
                ..State::default()
            })),
        };
        let state = relay.state.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = state.clone();
                // An end that is gone is no failure of the relay.
                thread::spawn(move || serve(stream, &state));
            }
        });
        Ok(relay)
    }

    /// A new conversation, with `words` in place of the agent's instructions.
    pub fn begin(&self, words: Option<&str>) {
        let mut state = lock(&self.state);
        *state = State {
            model: std::mem::take(&mut state.model),
            words: words.map(Into::into),
            ..State::default()
        };
    }

    /// The next message is answered with `calls` (`name` and `arguments`) and,
    /// once they are done, a word. The model sees none of it.
    pub fn answer(&self, calls: Vec<Value>) {
        let mut state = lock(&self.state);
        state.results.clear();
        state.calls = Some(calls);
    }

    /// What the calls of [`answer`](Self::answer) gave.
    pub fn results(&self) -> Vec<String> {
        lock(&self.state).results.clone()
    }

    /// What went to the model and came back since the last look, or why
    /// nothing may: the agent is not the one this relay knows.
    pub fn seen(&self) -> Result<Vec<Exchange>, String> {
        let mut state = lock(&self.state);
        match &state.wrong {
            Some(why) => Err(why.clone()),
            None => Ok(std::mem::take(&mut state.seen)),
        }
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Answers the requests of one connection.
fn serve(stream: TcpStream, state: &Mutex<State>) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut to = stream.try_clone()?;
    let mut from = BufReader::new(stream);
    while !from.fill_buf()?.is_empty() {
        let (first, headers) = head(&mut from)?;
        let mut body = Vec::new();
        Body::of(&headers, Some(0))?.read(&mut from, |part| {
            body.extend(part);
            Ok(())
        })?;
        let mut words = first.split(' ');
        let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or("/"));
        if method != "POST" || !path.ends_with("/chat/completions") {
            let end = pass(&mut to, state, method, path, &body, None)?;
            to.write_all(&end)?;
            continue;
        }
        let next = lock(state).take(&body);
        let body = match next {
            Ok(Next::Model(body)) => body,
            Ok(Next::Ours(message)) => {
                own(&mut to, &message)?;
                continue;
            }
            Err(why) => {
                let refusal = refusal(&why);
                lock(state).wrong = Some(why);
                to.write_all(&refusal)?;
                continue;
            }
        };
        let mut seen = Exchange {
            request: String::from_utf8_lossy(&body).into_owned(),
            ..Exchange::default()
        };
        let asked = Instant::now();
        let passed = pass(&mut to, state, method, path, &body, Some(&mut seen));
        seen.took = asked.elapsed();
        // Kept before the agent has the end: whoever then looks finds it.
        lock(state).seen.push(seen);
        to.write_all(&passed?)?;
    }
    Ok(())
}

/// Who answers a request.
enum Next {
    /// The model, sent this.
    Model(Vec<u8>),
    /// The relay, with this message.
    Ours(Value),
}

impl State {
    /// What becomes of the request `body`.
    fn take(&mut self, body: &[u8]) -> Result<Next, String> {
        // All but what is changed stays as the agent wrote it.
        let read = |e| format!("the agent's request is not understood: {e}");
        let mut all: BTreeMap<String, Box<RawValue>> =
            serde_json::from_slice(body).map_err(read)?;
        let said = all.remove("messages").ok_or("a request has no messages")?;
        let said: Vec<Box<RawValue>> = serde_json::from_str(said.get()).map_err(read)?;
        if self.calls.is_some() {
            return Ok(Next::Ours(self.play(&said)));
        }
        let mut kept = Vec::with_capacity(said.len());
        for (i, message) in said.into_iter().enumerate() {
            if !self.ours.iter().any(|r| r.contains(&i)) {
                kept.push(message);
            }
        }
        let system: Value = kept.first().map_or(Ok(Value::Null), |m| {
            serde_json::from_str(m.get()).map_err(read)
        })?;
        let place = system["content"]
            .as_str()
            .filter(|_| system["role"] == "system");
        let place = place.and_then(|text| {
            let text = &text[text.find(PLACE[0])?..];
            Some(&text[..text.find(PLACE[1])? + PLACE[1].len()])
        });
        let place = place.ok_or("the agent's system message is not one this command knows")?;
        if let Some(words) = self.words.as_deref().map(str::trim) {
            let text = format!("{WHO} {place} {words}");
            kept[0] = raw(json!({"role": "system", "content": text.trim_end()}).to_string());
        }
        let kept: Vec<_> = kept.iter().map(|m| m.get()).collect();
        all.insert("messages".into(), raw(format!("[{}]", kept.join(", "))));
        // The answer comes in pieces, whose last one has the count.
        let pieces = all.remove("stream").is_some_and(|s| s.get() == "true");
        if pieces {
            let count = json!({"include_usage": true});
            all.insert("stream_options".into(), raw(count.to_string()));
        }
        let mut body = b"{".to_vec();
        for (name, value) in &all {
            body.extend(format!("{}: {}, ", Value::from(name.as_str()), value.get()).as_bytes());
        }
        body.extend(format!("\"stream\": {pieces}}}").as_bytes());
        Ok(Next::Model(body))
    }

    /// The relay's own answer after what was `said`: its calls, or a word once
    /// they are done.
    fn play(&mut self, said: &[Box<RawValue>]) -> Value {
        let said: Vec<Value> = (said.iter())
            .map(|m| serde_json::from_str(m.get()).unwrap_or_default())
            .collect();
        let calls = self.calls.as_deref().unwrap_or_default();
        let asks = said.last().is_some_and(|m| m["role"] == "user");
        if asks && !calls.is_empty() {
            let call = |(i, c): (usize, &Value)| {
                let arguments = c["arguments"].to_string();
                json!({"index": i, "id": format!("own_{i}"), "type": "function",
                    "function": {"name": c["name"], "arguments": arguments}})
            };
            let calls: Vec<_> = calls.iter().enumerate().map(call).collect();
            return json!({"role": "assistant", "content": null, "tool_calls": calls});
        }
        let start = said.iter().rposition(|m| m["role"] == "user");
        let start = start.unwrap_or(said.len());
        let results = said[start..].iter().filter(|m| m["role"] == "tool");
        self.results = results
            .map(|m| m["content"].as_str().unwrap_or_default().into())
            .collect();
        // This answer is ours too.
        self.ours.push(start..said.len() + 1);
        self.calls = None;
        json!({"role": "assistant", "content": "Done."})
    }
}

fn raw(json: String) -> Box<RawValue> {
    RawValue::from_string(json).expect("made of what was read")
}

/// Sends a request to the model and its answer to `to` as it comes, but for the
/// end, which it returns. `seen` gets the answer whole and the count of tokens,
/// which `to` does not get if it comes by itself.
fn pass(
    to: &mut TcpStream,
    state: &Mutex<State>,
    method: &str,
    path: &str,
    body: &[u8],
    mut seen: Option<&mut Exchange>,
) -> io::Result<Vec<u8>> {
    let model = lock(state).model.clone();
    let asked = || {
        let mut model_end = TcpStream::connect(&model)?;
        model_end.set_nodelay(true)?;
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {model}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        model_end.write_all(&[head.as_bytes(), body].concat())?;
        let mut from = BufReader::new(model_end);
        let (first, headers) = head_of_answer(&mut from)?;
        Ok::<_, io::Error>((from, first, headers))
    };
    let (mut from, first, headers) = match asked() {
        Ok(answer) => answer,
        Err(e) => {
            let why = format!("no answer from the model at {model}: {e}");
            if let Some(seen) = seen {
                (seen.status, seen.answer) = (502, why.clone());
            }
            return Ok(refusal(&why));
        }
    };
    let kind = headers.get("content-type").map_or("text/plain", |k| k);
    let pieces = kind.starts_with("text/event-stream");
    let status = first.split_once(' ').map_or("502", |(_, status)| status);
    if let Some(seen) = &mut seen {
        seen.status = status.get(..3).and_then(|s| s.parse().ok()).unwrap_or(0);
    }
    write!(
        to,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nTransfer-Encoding: chunked\r\n\r\n"
    )?;
    let (mut came, mut whole) = (Vec::new(), Vec::new());
    let mut drop_blank = false;
    Body::of(&headers, None)?.read(&mut from, |part| {
        whole.extend(part);
        if !pieces {
            return chunk(to, part);
        }
        came.extend(part);
        while let Some(end) = came.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = came.drain(..=end).collect();
            // An event is a line and an empty one.
            let blank = line.trim_ascii().is_empty();
            if std::mem::take(&mut drop_blank) && blank {
                continue;
            }
            if let Some(seen) = &mut seen
                && let Some((tokens, alone)) = line.strip_prefix(b"data:").and_then(count)
            {
                seen.tokens = Some(tokens);
                if alone {
                    drop_blank = true;
                    continue;
                }
            }
            chunk(to, &line)?;
        }
        Ok(())
    })?;
    chunk(to, &came)?;
    if let Some(seen) = seen {
        if !pieces {
            seen.tokens = count(&whole).map(|(tokens, _)| tokens);
        }
        seen.answer = String::from_utf8_lossy(&whole).into_owned();
    }
    Ok(b"0\r\n\r\n".into())
}

/// The tokens read and written that `data` tells of, and whether it holds
/// nothing else of an answer.
fn count(data: &[u8]) -> Option<((u64, u64), bool)> {
    let data: Value = serde_json::from_slice(data).ok()?;
    let of = |name: &str| data["usage"][name].as_u64();
    let tokens = (of("prompt_tokens")?, of("completion_tokens")?);
    let alone = data["choices"].as_array().is_some_and(Vec::is_empty);
    Some((tokens, alone))
}

fn chunk(to: &mut TcpStream, part: &[u8]) -> io::Result<()> {
    if part.is_empty() {
        return Ok(()); // it would be the end
    }
    let size = format!("{:x}\r\n", part.len());
    to.write_all(&[size.as_bytes(), part, b"\r\n"].concat())
}

/// Answers with `message` in one piece.
fn own(to: &mut TcpStream, message: &Value) -> io::Result<()> {
    let choice = json!({"choices": [{"index": 0, "delta": message, "finish_reason": "stop"}]});
    let body = format!("data: {choice}\n\ndata: [DONE]\n\n");
    write!(
        to,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn refusal(why: &str) -> Vec<u8> {
    let head = "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain";
    format!("{head}\r\nContent-Length: {}\r\n\r\n{why}", why.len()).into()
}

type Headers = BTreeMap<String, String>;

/// The first line and the headers, their names in small letters.
fn head(from: &mut impl BufRead) -> io::Result<(String, Headers)> {
    let mut from = from.take(HEAD as u64);
    let mut line = || {
        let mut line = String::new();
        match from.read_line(&mut line)? {
            _ if line.ends_with('\n') => Ok(line.trim_end().to_string()),
            _ => Err(bad("a head that does not end")),
        }
    };
    let first = line()?;
    if !first.contains("HTTP/1.") {
        return Err(bad("no HTTP"));
    }
    let mut headers = Headers::new();
    loop {
        let line = line()?;
        if line.is_empty() {
            return Ok((first, headers));
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.to_ascii_lowercase(), value.trim().into());
        }
    }
}

/// [`head`], past what a server says before its answer (`100 Continue`).
fn head_of_answer(from: &mut impl BufRead) -> io::Result<(String, Headers)> {
    loop {
        let (first, headers) = head(from)?;
        if !first.contains(" 1") || first.contains(" 101") {
            return Ok((first, headers));
        }
    }
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// How a body ends.
enum Body {
    Length(usize),
    Chunks,
    /// With the connection.
    Close,
}

impl Body {
    /// By its `headers`; without a length it has `none`, or goes to the end.
    fn of(headers: &Headers, none: Option<usize>) -> io::Result<Self> {
        if (headers.get("transfer-encoding")).is_some_and(|e| e.eq_ignore_ascii_case("chunked")) {
            return Ok(Self::Chunks);
        }
        Ok(match headers.get("content-length") {
            Some(n) => Self::Length(n.parse().map_err(|_| bad("a length that is none"))?),
            None => none.map_or(Self::Close, Self::Length),
        })
    }

    /// Gives `each` the parts as they come.
    fn read(
        self,
        from: &mut impl BufRead,
        mut each: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut left = BODY;
        let mut some = |from: &mut dyn BufRead, mut n: usize, to_end: bool| {
            while n > 0 {
                let part = from.fill_buf()?;
                let size = part.len().min(n);
                match size {
                    0 if to_end => return Ok(()),
                    0 => return Err(bad("a body that is cut")),
                    _ if size > left => return Err(bad("a body that is too long")),
                    _ => each(&part[..size])?,
                }
                from.consume(size);
                (n, left) = (n - size, left - size);
            }
            Ok(())
        };
        match self {
            Self::Length(n) => some(from, n, false),
            Self::Close => some(from, usize::MAX, true),
            Self::Chunks => loop {
                let mut line = String::new();
                from.by_ref().take(HEAD as u64).read_line(&mut line)?;
                let size = line.split(';').next().unwrap_or("").trim();
                let size = usize::from_str_radix(size, 16).map_err(|_| bad("a bad chunk"))?;
                some(from, size, false)?;
                // The line's end, or after the last chunk what follows it.
                line.clear();
                while from.by_ref().take(HEAD as u64).read_line(&mut line)? > 2 && size == 0 {
                    line.clear();
                }
                if size == 0 {
                    return Ok(());
                }
            },
        }
    }
}

#[cfg(test)]
mod tests;
