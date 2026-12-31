//! The models that the server of `--llm` has, and whether each would fit in
//! this computer's graphics cards (design D3 and D4 of `add-web-models`). All
//! that is read here is text of a stranger: bounded, and shown as it is.

use crate::accel::http::Timed;
use crate::gate::Server;
use crate::shown;
use crate::web::http::Head;
use crate::web::lock;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::net::{SocketAddrV4, TcpStream};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long what was read is given again.
const FRESH: Duration = Duration::from_secs(5);
/// How long the server has for all it is asked.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long it has to unload a model.
const UNLOADING: Duration = Duration::from_secs(15);
/// Most bytes of one of its answers.
const MAX_ANSWER: u64 = 1 << 20;
/// Most models, and characters of a name.
const MAX_MODELS: usize = 500;
const MAX_NAME: usize = 200;
/// Most bytes a model or a card may say it has: 1 PiB.
const MAX_SIZE: u64 = 1 << 50;

/// What tells the cards' memory, and how long and how much it may say.
const CARDS: &str = "nvidia-smi";
const CARDS_PATIENCE: Duration = Duration::from_secs(2);
const CARDS_ANSWER: u64 = 16 << 10;

/// The models of one server.
pub struct Models {
    pub server: Server,
    /// As it was given to `rhizo web`.
    pub llm: String,
    /// Its model for who chooses none.
    pub given: String,
    /// The server runs on this computer, with its cards.
    here: bool,
    cards: &'static str,
    last: Mutex<Last>,
}

#[derive(Default)]
struct Last {
    /// The last answer, and when it was read.
    read: Option<(Instant, Value)>,
    /// What was in it.
    models: Vec<Model>,
    /// What the models seen loaded took then.
    took: HashMap<String, u64>,
}

/// A model in the server's list.
#[derive(Debug, Default, PartialEq)]
struct Model {
    name: String,
    /// Its bytes on disk.
    size: Option<u64>,
    parameters: String,
    quantization: String,
    /// It does not run on the server's computer.
    hosted: bool,
    /// Whether it calls tools, if that is known.
    tools: Option<bool>,
    loaded: Option<Loaded>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Loaded {
    /// Its bytes in memory, and those of them on the graphics cards.
    size: u64,
    card: u64,
    /// The tokens it can read at once.
    context: Option<u64>,
    /// When it is unloaded if nobody uses it, as the server writes it.
    until: String,
}

/// The memory of all the cards together, in bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cards {
    total: u64,
    free: u64,
}

impl Models {
    pub fn new(server: Server, llm: String, given: String) -> Self {
        let own = crate::floor::own_addresses().unwrap_or_default();
        let ip = *server.address().ip();
        Models {
            here: ip.is_loopback() || own.contains(&ip),
            server,
            llm,
            given,
            cards: CARDS,
            last: Mutex::default(),
        }
    }

    /// The list as the page gets it.
    pub fn list(&self) -> Value {
        // Who asks meanwhile waits for the same answer.
        let mut last = lock(&self.last);
        if let Some((when, list)) = &last.read
            && when.elapsed() < FRESH
        {
            return list.clone();
        }
        let list = self.read(&mut last);
        last.read = Some((Instant::now(), list.clone()));
        list
    }

    /// The names of those that a task may have, the one of the arguments first.
    pub fn names(&self) -> Vec<String> {
        self.list();
        let last = lock(&self.last);
        let there = last.models.iter().filter(|m| !m.hosted);
        let others = there.map(|m| &m.name).filter(|n| **n != self.given);
        std::iter::once(&self.given)
            .chain(others)
            .cloned()
            .collect()
    }

    /// The model that the page has as `name`, if a task may have it.
    pub fn choose(&self, name: &str) -> Result<String, String> {
        self.list();
        let last = lock(&self.last);
        let mut models = last.models.iter();
        let model = models.find(|m| shown(m.name.as_bytes()) == name);
        match model {
            None => Err("the model server does not have that model now".into()),
            // Until there is a way to accept it (design D9).
            Some(m) if m.hosted => Err("that model does not run on this computer".into()),
            Some(m) => Ok(m.name.clone()),
        }
    }

    /// The model that the page has as `name`, if it can be unloaded.
    pub fn loaded(&self, name: &str) -> Result<String, String> {
        self.list();
        let last = lock(&self.last);
        let mut loaded = last.models.iter().filter(|m| m.loaded.is_some());
        let model = loaded.find(|m| shown(m.name.as_bytes()) == name);
        let model = model.ok_or("the model server does not have it loaded now")?;
        Ok(model.name.clone())
    }

    /// Has the server unload `model`, as Ollama documents it.
    pub fn unload(&self, model: &str) -> Result<(), String> {
        let ask = json!({ "model": model, "keep_alive": 0, "stream": false }).to_string();
        let path = self.server.path("/api/generate");
        let until = Instant::now() + UNLOADING;
        let answer = send(self.server.address(), "POST", &path, &ask, until);
        // What there is now is not what was read before.
        lock(&self.last).read = None;
        match answer.is_some_and(|a| a["done_reason"] == "unload") {
            true => Ok(()),
            false => Err("the model server did not say that it unloaded it".into()),
        }
    }

    fn read(&self, last: &mut Last) -> Value {
        let until = Instant::now() + PATIENCE;
        let ask = |path: &str| get(self.server.address(), &self.server.path(path), until);
        let tags = ask("/api/tags").and_then(|tags| tagged(&tags));
        // `llama-server` answers the first of the two as well.
        let loaded = tags.is_some().then(|| ask("/api/ps")).flatten();
        let loaded = loaded.as_ref().and_then(|ps| ps["models"].as_array());
        let (kind, mut models) = match (tags, loaded) {
            (Some(mut models), Some(loaded)) => {
                is_loaded(&mut models, loaded);
                ("ollama", models)
            }
            _ => match ask("/v1/models").and_then(|list| named(&list)) {
                Some(models) => ("names", models),
                None => ("none", Vec::new()),
            },
        };
        let cut = models.len() > MAX_MODELS;
        models.truncate(MAX_MODELS);
        let took = &mut last.took;
        took.retain(|name, _| models.iter().any(|m| m.name == *name));
        for model in &models {
            if let Some(loaded) = &model.loaded {
                took.insert(model.name.clone(), loaded.size);
            }
        }
        let cards = (self.here && kind == "ollama").then(|| cards(self.cards));
        let cards = cards.flatten();
        let told: Vec<_> = (models.iter())
            .map(|m| m.told(fits(m, took.get(&m.name).copied(), cards)))
            .collect();
        last.models = models;
        json!({
            "kind": kind,
            "given": shown(self.given.as_bytes()),
            "models": told,
            "cut": cut,
            "cards": cards.map(|c| json!({ "total": c.total, "free": c.free })),
        })
    }
}

impl Model {
    fn told(&self, fits: &str) -> Value {
        let text = |t: &str| shown(t.as_bytes());
        json!({
            "name": text(&self.name),
            "size": self.size,
            "parameters": text(&self.parameters),
            "quantization": text(&self.quantization),
            "hosted": self.hosted,
            "tools": self.tools,
            "fits": fits,
            "loaded": self.loaded.as_ref().map(|l| json!({
                "size": l.size,
                "card": l.card,
                "context": l.context,
                "until": text(&l.until),
            })),
        })
    }
}

/// Whether `model`, which `took` so many bytes when it was last loaded, would
/// fit in `cards`: an estimate.
fn fits(model: &Model, took: Option<u64>, cards: Option<Cards>) -> &'static str {
    // Our guess: its size on disk, a fifth more, and 1 GiB.
    let guess = model.size.map(|s| s + s / 5 + (1 << 30));
    let (Some(needs), Some(cards)) = (took.or(guess), cards) else {
        return "unknown";
    };
    match needs {
        _ if model.hosted || model.loaded.is_some() => "unknown",
        n if n <= cards.free => "yes",
        n if n <= cards.total => "beside",
        _ => "larger",
    }
}

/// The text of `value`, cut at [`MAX_NAME`] characters.
fn text(value: &Value) -> String {
    let text = value.as_str().unwrap_or_default();
    text.chars().take(MAX_NAME).collect()
}

/// The name in `value`. One cut would be another's.
fn name(value: &Value) -> Option<String> {
    let name = value.as_str()?;
    let fits = !name.is_empty() && name.chars().nth(MAX_NAME).is_none();
    fits.then(|| name.into())
}

fn size(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&s| s <= MAX_SIZE)
}

/// The models of Ollama's `/api/tags` that one can talk to.
fn tagged(answer: &Value) -> Option<Vec<Model>> {
    let models = answer["models"].as_array()?.iter().take(MAX_MODELS + 1);
    let one = |m: &Value| {
        let does = m["capabilities"].as_array();
        let can = |what: &str| does.map(|d| d.iter().any(|c| c == what));
        if can("completion") == Some(false) {
            return None;
        }
        Some(Model {
            name: name(&m["name"])?,
            size: size(&m["size"]),
            parameters: text(&m["details"]["parameter_size"]),
            quantization: text(&m["details"]["quantization_level"]),
            // One it does not understand counts as hosted too.
            hosted: !matches!(&m["remote_host"], Value::Null)
                && m["remote_host"].as_str() != Some(""),
            tools: can("tools"),
            loaded: None,
        })
    };
    Some(models.filter_map(one).collect())
}

/// Adds to `models` what `/api/ps` says of those that are `loaded`.
fn is_loaded(models: &mut [Model], loaded: &[Value]) {
    for l in loaded.iter().take(MAX_MODELS) {
        let Some(model) = models.iter_mut().find(|m| l["name"] == *m.name) else {
            continue;
        };
        let Some(all) = size(&l["size"]) else {
            continue;
        };
        model.loaded = Some(Loaded {
            size: all,
            card: size(&l["size_vram"]).unwrap_or(0).min(all),
            context: size(&l["context_length"]).filter(|&c| c > 0),
            until: text(&l["expires_at"]),
        });
    }
}

/// The models of a server that only tells their names.
fn named(answer: &Value) -> Option<Vec<Model>> {
    let models = answer["data"].as_array()?.iter().take(MAX_MODELS + 1);
    let one = |m: &Value| {
        let name = name(&m["id"])?;
        Some(Model {
            name,
            ..Model::default()
        })
    };
    Some(models.filter_map(one).collect())
}

/// The JSON at `path` of the server at `address`, if it is whole by `until`.
fn get(address: SocketAddrV4, path: &str, until: Instant) -> Option<Value> {
    send(address, "GET", path, "", until)
}

/// The JSON it answers to `body`.
fn send(
    address: SocketAddrV4,
    method: &str,
    path: &str,
    body: &str,
    until: Instant,
) -> Option<Value> {
    let left = until.checked_duration_since(Instant::now())?;
    let stream = TcpStream::connect_timeout(&address.into(), left).ok()?;
    let mut stream = Timed {
        stream: &stream,
        until,
    };
    // HTTP/1.0: the answer is not in chunks, and the connection ends with it.
    let length = body.len();
    let request = format!(
        "{method} {path} HTTP/1.0\r\nHost: {address}\r\n\
         Content-Type: application/json\r\nContent-Length: {length}\r\n\r\n{body}"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut from = BufReader::new(stream);
    let head = Head::read(&mut from).ok()??;
    if head.status() != Some(200) {
        return None;
    }
    let length = head.header("content-length").and_then(|l| l.parse().ok());
    let most = length.unwrap_or(u64::MAX).min(MAX_ANSWER + 1);
    let mut body = Vec::new();
    from.take(most).read_to_end(&mut body).ok()?;
    // What is cut is no JSON.
    serde_json::from_slice(&body).ok()
}

/// The memory of this computer's cards, if `program` tells it in time.
fn cards(program: &str) -> Option<Cards> {
    let mut child = Command::new(program)
        .args([
            "--query-gpu=index,name,memory.total,memory.free",
            "--format=csv,noheader,nounits",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let out = child.stdout.take();
    let (say, said) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = out.map(|o| o.take(CARDS_ANSWER + 1).read_to_string(&mut text));
        let whole = matches!(read, Some(Ok(n)) if n as u64 <= CARDS_ANSWER);
        let _ = say.send(whole.then_some(text));
    });
    let text = said.recv_timeout(CARDS_PATIENCE).ok().flatten();
    // Ended already, or not wanted any more, with what it started.
    // SAFETY: it only signals the group of a child not waited for yet.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    let _ = child.wait();
    total(&text?)
}

/// The sum of the cards in `text`, one a line; `None` if one is not in numbers.
fn total(text: &str) -> Option<Cards> {
    let mut sum = None;
    for line in text.lines() {
        let mut parts = line.rsplitn(3, ',');
        let mut mib = || {
            let mib: u64 = parts.next()?.trim().parse().ok()?;
            mib.checked_mul(1 << 20).filter(|&b| b <= MAX_SIZE)
        };
        let (free, total) = (mib()?, mib()?);
        let before = sum.unwrap_or(Cards { total: 0, free: 0 });
        sum = Some(Cards {
            total: before.total + total,
            free: before.free + free,
        });
    }
    sum
}

#[cfg(test)]
#[path = "models_tests.rs"]
mod tests;
