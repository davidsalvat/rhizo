//! `rhizo proxy`, the package proxy of builder cells (design D5a of
//! `add-cell-modules`): it serves exactly the files a build's lockfile
//! pins, with exactly the hashes it pins, from exactly the configured
//! index.
//!
//! A build registers its lockfile and gets a token; the builder's index
//! is `http://<proxy>/<token>/simple/`. A simple page (PEP 503 HTML or
//! PEP 691 JSON, as the client asks) lists only the files of a pinned
//! project whose SHA-256 the lockfile pins, each at
//! `/<token>/files/<sha256>/<filename>`. A file is streamed from upstream
//! (HTTPS, verified, redirects only to the index's and the file host's
//! origins) into a temporary file and hashed, and reaches the builder
//! only once its hash matches the pin; verified files are kept in a
//! content-addressed cache, which `--offline` serves alone. Every request
//! is one JSON line in `<state>/proxy/proxy-<date>.jsonl`; a build's
//! summary goes into the audit log when its token dies.
//!
//! What a builder or an index can make the host spend is bounded (change
//! `bound-package-proxy`): each request ends by one deadline, and with its
//! build; one request goes upstream at a time; a build's requests, the
//! refusals logged that name no build, and the text of a log line have
//! their most.
//!
//! What reads all that is a process of its own (change
//! `confine-package-proxy`): `child` serves, with what is in this file;
//! `parent` starts it, opens its connections and keeps the logs.

mod child;
mod parent;

pub use child::main as serve;
pub use parent::Proxy;

use child::Voice;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// The hidden command that serves, with the descriptors it is given.
pub const COMMAND: &str = "__proxy";
/// The option that lets the proxy go on where its files cannot be confined.
pub const OPEN_FILES: &str = "--proxy-can-change-my-files";

/// What a proxy was asked by options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Terms {
    /// It serves its cache alone.
    pub offline: bool,
    /// [`OPEN_FILES`] was given.
    pub open_files: bool,
}

/// What the child asks a connection to: the index, or the file host.
const INDEX: u8 = b'i';
const FILES: u8 = b'f';
/// The JSON form of a simple page (PEP 691).
const JSON_PAGE: &str = "application/vnd.pypi.simple.v1+json";
/// Redirects followed for one upstream request.
const MAX_HOPS: usize = 5;
/// Bytes of an upstream simple page.
const MAX_PAGE: u64 = 64 << 20;
/// Bytes of a request's head.
const MAX_HEAD: usize = 8 << 10;
/// Characters of each text in a log line that a client or the index chose.
const MAX_TEXT: usize = 512;

/// The proxy's configuration (`~/.config/rhizo/proxy.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The simple index, ending in `/`.
    pub index: String,
    /// The host files are served from, ending in `/`.
    pub files: String,
    /// The CA certificates upstream is verified against, instead of the
    /// system's.
    pub ca: Option<PathBuf>,
    /// Bytes of one file at most.
    pub max_file: u64,
    /// Requests of one build served at once.
    pub max_connections: usize,
    /// Connections held at once, those that have named no build included.
    pub max_clients: usize,
    /// How long a build's token lives at most.
    pub build_time: Duration,
    /// How long a client has to send its request, and may then take nothing
    /// of the reply.
    pub idle: Duration,
    /// How long one request may take in all, its reply taken included.
    pub request_time: Duration,
    /// Requests one build may make.
    pub max_requests: u32,
    /// Requests logged that name no live build.
    pub max_strangers: u32,
    /// Retries of a failed upstream request.
    pub retries: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            index: "https://pypi.org/simple/".into(),
            files: "https://files.pythonhosted.org/".into(),
            ca: None,
            max_file: 1 << 30,
            max_connections: 8,
            max_clients: 256,
            build_time: Duration::from_secs(3600),
            idle: Duration::from_secs(60),
            request_time: Duration::from_secs(1800),
            max_requests: 10_000,
            max_strangers: 1000,
            retries: 2,
        }
    }
}

impl Config {
    /// The configuration `text` holds: `key = value` lines (`index`,
    /// `files`, `ca` as strings; `max_file_bytes`, `build_secs` as
    /// numbers), `#` comments; keys not given keep their defaults.
    pub fn parse(text: &str) -> Result<Config, String> {
        let mut c = Config::default();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .map(|(k, v)| (k.trim(), v.trim()))
                .ok_or_else(|| format!("not a key and value: `{line}`"))?;
            let text = || {
                value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .filter(|v| !v.contains('"'))
                    .ok_or_else(|| format!("`{key}` needs a quoted string"))
            };
            let number = || {
                value
                    .parse::<u64>()
                    .map_err(|_| format!("`{key}` needs a number"))
            };
            match key {
                "index" => c.index = text()?.into(),
                "files" => c.files = text()?.into(),
                "ca" => c.ca = Some(PathBuf::from(text()?)),
                "max_file_bytes" => c.max_file = number()?,
                "build_secs" => c.build_time = Duration::from_secs(number()?),
                _ => return Err(format!("unknown key `{key}`")),
            }
        }
        for url in [&c.index, &c.files] {
            if origin(url).is_none() || !url.ends_with('/') {
                return Err(format!("`{url}` is not an https:// URL ending in `/`"));
            }
        }
        Ok(c)
    }

    /// `~/.config/rhizo/proxy.toml`, or the defaults without it.
    pub fn load() -> Result<Config, String> {
        let Some(home) = std::env::var_os("HOME") else {
            return Ok(Config::default());
        };
        let path = Path::new(&home).join(".config/rhizo/proxy.toml");
        match fs::read_to_string(&path) {
            Ok(text) => Config::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }
}

/// A project's name as the index compares it (PEP 503).
pub fn normalize(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

/// What a lockfile pins of one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub version: String,
    /// The SHA-256 of each file allowed, in hex.
    pub hashes: BTreeSet<String>,
}

/// A lockfile: `name==version --hash=sha256:<hex>...` per project, as
/// `pip install --require-hashes` reads it (`\` continues a line, `#`
/// starts a comment).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    /// By normalized name.
    pub pins: BTreeMap<String, Pin>,
}

fn is_sha256(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Lock {
    pub fn parse(text: &str) -> Result<Lock, String> {
        let mut lock = Lock::default();
        let joined = text.replace("\\\r\n", " ").replace("\\\n", " ");
        for line in joined.lines() {
            let line = line.split(" #").next().unwrap_or_default().trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut words = line.split_whitespace();
            let first = words.next().unwrap_or_default();
            let (name, version) = first
                .split_once("==")
                .filter(|(n, v)| {
                    !n.is_empty()
                        && n.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                        && !v.is_empty()
                        && v.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._+!-".contains(&b))
                })
                .ok_or_else(|| format!("`{first}`: not a pinned `name==version`"))?;
            let mut hashes = BTreeSet::new();
            for word in words {
                let hash = word
                    .strip_prefix("--hash=sha256:")
                    .filter(|h| is_sha256(h))
                    .ok_or_else(|| format!("`{name}`: `{word}` is not --hash=sha256:<hex>"))?;
                hashes.insert(hash.to_string());
            }
            if hashes.is_empty() {
                return Err(format!("`{name}` pins no hash"));
            }
            let pin = Pin {
                version: version.into(),
                hashes,
            };
            if lock.pins.insert(normalize(name), pin).is_some() {
                return Err(format!("`{name}` is pinned twice"));
            }
        }
        Ok(lock)
    }

    fn pins(&self, sha: &str) -> bool {
        self.pins.values().any(|p| p.hashes.contains(sha))
    }
}

/// The origin (`host:port`) of an `https://` URL.
pub fn origin(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let has_port = authority
        .rsplit_once(':')
        .is_some_and(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    Some(match has_port {
        true => authority.to_ascii_lowercase(),
        false => format!("{}:443", authority.to_ascii_lowercase()),
    })
}

/// `link` of the page at `base`, made absolute.
pub fn resolve(base: &str, link: &str) -> String {
    if link.contains("://") {
        return link.into();
    }
    let scheme_end = base.find("://").map_or(0, |i| i + 3);
    if link.starts_with('/') {
        let host_end = base[scheme_end..]
            .find('/')
            .map_or(base.len(), |i| scheme_end + i);
        return format!("{}{link}", &base[..host_end]);
    }
    let dir = base.split(['?', '#']).next().unwrap_or(base);
    let dir = &dir[..dir.rfind('/').map_or(dir.len(), |i| i + 1)];
    format!("{dir}{link}")
}

/// Whether `name` may be a file's name in a path.
fn is_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+!-".contains(&b))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What a build fetched and was refused, for its summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    pub served: u64,
    pub denied: u64,
    pub mismatches: u64,
    pub upstream_errors: u64,
    /// Files served: name and SHA-256.
    pub files: BTreeSet<(String, String)>,
}

/// What the parent tells the child, one JSON line each; the child answers
/// each.
#[derive(Debug, Serialize, Deserialize)]
enum Order {
    Start(Start),
    Register { token: String, build: NewBuild },
    End(String),
}

#[derive(Debug, Serialize, Deserialize)]
struct Start {
    config: Config,
    /// The certificates upstream is verified against (DER, base64).
    roots: Vec<String>,
    dir: PathBuf,
    offline: bool,
    /// Whether to give up every file but the cache.
    confine_files: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct NewBuild {
    name: String,
    lock: Lock,
}

/// What the child tells the parent, one JSON line each.
#[derive(Debug, Serialize, Deserialize)]
enum Say {
    Ready,
    Registered,
    Ended(Summary),
    Log(Line),
    /// Its last word.
    Failed(String),
}

/// A request's line in the log.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    build: String,
    client: String,
    method: String,
    path: String,
    decision: String,
    reason: String,
    upstream: String,
    sha256: String,
    bytes: u64,
    ms: u64,
}

#[derive(Debug)]
struct Build {
    name: String,
    lock: Lock,
    started: Instant,
    ended: bool,
    connections: usize,
    requests: u32,
    /// Files seen on pinned pages: SHA-256 to upstream URL and name.
    seen: HashMap<String, (String, String)>,
    summary: Summary,
}

impl NewBuild {
    fn live(self) -> Build {
        Build {
            name: self.name,
            lock: self.lock,
            started: Instant::now(),
            ended: false,
            connections: 0,
            requests: 0,
            seen: HashMap::new(),
            summary: Summary::default(),
        }
    }
}

/// What is read of an upstream page (PEP 691, which requires each).
#[derive(Deserialize)]
struct Page {
    files: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    filename: String,
    url: String,
    hashes: Hashes,
}

#[derive(Deserialize)]
struct Hashes {
    sha256: Option<String>,
}

/// The outcome of one request, for its log line.
#[derive(Debug, Default)]
struct Entry {
    token: String,
    build: String,
    decision: &'static str,
    reason: String,
    upstream: String,
    sha256: String,
    bytes: u64,
    /// Past what its build may ask and the log says once.
    unlogged: bool,
}

/// A response: its status, type and body.
enum Reply {
    Bytes(u16, &'static str, Vec<u8>),
    File(File, u64),
}

impl Reply {
    fn status(status: u16, why: &str) -> Reply {
        Reply::Bytes(status, "text/plain", format!("{why}\n").into_bytes())
    }
}

/// Why an upstream request failed.
enum Fail {
    /// Refused here (its reason): a redirect elsewhere, a file too large.
    Denied(String),
    /// The file's SHA-256 is not its pin.
    Mismatch(String),
    Upstream(String),
}

#[derive(Debug)]
struct Inner {
    config: Config,
    dir: PathBuf,
    offline: bool,
    agent: ureq::Agent,
    voice: Voice,
    builds: Mutex<HashMap<String, Build>>,
    /// Held by the one request that goes upstream.
    upstream: Mutex<()>,
    /// Requests that named no live build.
    strangers: AtomicU32,
}

/// Deletes the unfinished downloads in `dir` of proxies that were killed:
/// those older than a build may take, since another proxy may be writing one.
fn sweep(dir: &Path, build_time: Duration) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = || entry.metadata().ok()?.modified().ok()?.elapsed().ok();
        let part = entry.path().extension().is_some_and(|e| e == "part");
        if part && old().is_some_and(|age| age > build_time) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Serves the clients of `listener`, each in a thread.
fn accept(listener: TcpListener, inner: &Arc<Inner>) {
    let serving = Arc::clone(inner);
    std::thread::spawn(move || {
        let clients = Arc::new(());
        for stream in listener.incoming() {
            let inner = Arc::clone(&serving);
            let client = Arc::clone(&clients);
            if stream.is_err() || Arc::strong_count(&clients) > inner.config.max_clients + 1 {
                // Full, here or in the process: a client leaves within
                // `idle` of doing nothing.
                drop(stream);
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let _ = std::thread::Builder::new().spawn(move || {
                let _client = client;
                inner.serve(&stream.expect("checked above"));
            });
        }
    });
}

/// The certificates to verify upstream with (DER, base64): the configured
/// CA file's, or the system's.
pub fn roots(config: &Config) -> Result<Vec<String>, String> {
    use ureq::tls::PemItem;
    let encode = crate::module::base64_encode;
    let roots: Vec<String> = match &config.ca {
        Some(path) => {
            let pem = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            ureq::tls::parse_pem(&pem)
                .filter_map(|item| match item {
                    Ok(PemItem::Certificate(c)) => Some(encode(c.der())),
                    _ => None,
                })
                .collect()
        }
        None => rustls_native_certs::load_native_certs()
            .certs
            .iter()
            .map(|c| encode(c.as_ref()))
            .collect(),
    };
    if roots.is_empty() {
        return Err("no CA certificate to verify the index with".into());
    }
    Ok(roots)
}

/// The HTTPS client over connections of `broker`'s ([`verified`]).
fn agent(roots: &[String], broker: child::Broker) -> Result<ureq::Agent, String> {
    let connector = child::connector(broker);
    Ok(ureq::Agent::with_parts(
        verified(roots)?,
        connector,
        child::Nowhere,
    ))
}

/// An HTTPS client that opens its own connections ([`verified`]).
pub fn direct(roots: &[String]) -> Result<ureq::Agent, String> {
    Ok(ureq::Agent::new_with_config(verified(roots)?))
}

/// Of an HTTPS client: verified against `roots`, no redirect followed by
/// itself, no proxy, no HTTP.
fn verified(roots: &[String]) -> Result<ureq::config::Config, String> {
    use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};
    let roots: Vec<Certificate<'static>> = roots
        .iter()
        .map(|r| {
            let der = crate::module::base64_decode(r).ok_or("a root that is no base64")?;
            Ok(Certificate::from_der(&der).to_owned())
        })
        .collect::<Result<_, String>>()?;
    // ring rather than aws-lc-rs: much smaller, but without post-quantum key
    // exchange (what the deprecation is about). Package files are public and
    // checked by their hashes. A registry login recorded today could be read
    // by whoever breaks the exchange one day, so it is to be a token that can
    // only pull and can be changed (design D5 of `add-images`).
    #[allow(
        deprecated,
        reason = "ring has no post-quantum key exchange; see above"
    )]
    let provider = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::Specific(Arc::new(roots)))
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build();
    Ok(ureq::Agent::config_builder()
        .tls_config(tls)
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .https_only(true)
        .build())
}

/// Reads from a client until a deadline, however often it sends.
pub struct Until<'a>(pub &'a TcpStream, pub Instant);

impl Read for Until<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.1.saturating_duration_since(Instant::now());
        // No time left is an error of its own.
        self.0.set_read_timeout(Some(left))?;
        self.0.read(buf)
    }
}

/// A request's method, path and `Accept` header, sent by `deadline`.
fn read_head(stream: &TcpStream, deadline: Instant) -> Option<(String, String, String)> {
    let mut reader = BufReader::new(Until(stream, deadline).take(MAX_HEAD as u64));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut words = line.split_whitespace();
    let (method, path) = (words.next()?.to_string(), words.next()?.to_string());
    let mut accept = String::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 {
            return None;
        }
        let header = header.trim_end();
        if header.is_empty() {
            return Some((method, path, accept));
        }
        if let Some((k, v)) = header.split_once(':')
            && k.eq_ignore_ascii_case("accept")
        {
            accept = v.trim().to_string();
        }
    }
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// Writes to a client while `left` gives time, at most `idle` for each
/// write.
pub struct While<'a, F>(pub &'a TcpStream, pub Duration, pub F);

impl<F: Fn() -> io::Result<Duration>> Write for While<'_, F> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.set_write_timeout(Some((self.2)()?.min(self.1)))?;
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// `text` as a log line has it: [`MAX_TEXT`] characters at most.
fn clipped(text: &str) -> String {
    match text.char_indices().nth(MAX_TEXT) {
        Some((at, _)) => format!("{}... ({} bytes)", &text[..at], text.len()),
        None => text.into(),
    }
}

fn send(stream: &mut impl Write, reply: Reply) -> io::Result<u64> {
    let (status, kind, len) = match &reply {
        Reply::Bytes(s, k, b) => (*s, *k, b.len() as u64),
        Reply::File(_, len) => (200, "application/octet-stream", *len),
    };
    write!(
        stream,
        "HTTP/1.1 {status} {}\r\nContent-Type: {kind}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n",
        status_text(status)
    )?;
    match reply {
        Reply::Bytes(_, _, body) => stream.write_all(&body)?,
        Reply::File(mut file, _) => {
            io::copy(&mut file, stream)?;
        }
    }
    stream.flush()?;
    Ok(len)
}

/// The date of `secs` since 1970, `YYYY-MM-DD` (civil, UTC).
fn date(secs: u64) -> String {
    let days = (secs / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Counts a request of a build while it is served.
struct Held<'a>(&'a Inner, String);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some(b) = self.0.builds().get_mut(&self.1) {
            b.connections -= 1;
        }
    }
}

impl Inner {
    fn new(config: Config, dir: PathBuf, offline: bool, agent: ureq::Agent, voice: Voice) -> Inner {
        Inner {
            config,
            dir,
            offline,
            agent,
            voice,
            builds: Mutex::new(HashMap::new()),
            upstream: Mutex::new(()),
            strangers: AtomicU32::new(0),
        }
    }

    /// Ends the build of `token`; what it fetched and was refused.
    fn end(&self, token: &str) -> Option<Summary> {
        let mut builds = self.builds();
        let build = builds.get_mut(token).filter(|b| !b.ended)?;
        build.ended = true;
        Some(build.summary.clone())
    }

    fn builds(&self) -> std::sync::MutexGuard<'_, HashMap<String, Build>> {
        self.builds.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn serve(&self, stream: &TcpStream) {
        let t0 = Instant::now();
        let client = stream
            .peer_addr()
            .map(|a| a.to_string())
            .unwrap_or_default();
        let mut entry = Entry::default();
        let mut deadline = t0 + self.config.request_time;
        // Counted until the reply is sent.
        let mut held = None;
        let (method, path, reply) = match read_head(stream, t0 + self.config.idle) {
            Some((method, path, accept)) => {
                let reply = self.route(
                    &method,
                    &path,
                    &accept,
                    &mut entry,
                    &mut held,
                    &mut deadline,
                );
                (method, path, reply)
            }
            None => (
                String::new(),
                String::new(),
                Reply::status(400, "bad request"),
            ),
        };
        if entry.decision.is_empty() {
            entry.decision = "denied";
        }
        let failed = matches!(reply, Reply::Bytes(s, ..) if s != 200);
        // A client that stalls, or takes too long in all, gives its place
        // back.
        let left = || self.left(held.is_some().then_some(&entry.token), deadline);
        let sent = send(&mut While(stream, self.config.idle, left), reply).unwrap_or(0);
        if !failed {
            entry.bytes = sent;
        }
        self.count(&entry);
        if entry.build.is_empty() {
            let n = self.strangers.fetch_add(1, Ordering::Relaxed);
            match n.cmp(&self.config.max_strangers) {
                std::cmp::Ordering::Less => {}
                std::cmp::Ordering::Equal => {
                    entry.reason = "no more requests without a live build are logged".into();
                }
                std::cmp::Ordering::Greater => entry.unlogged = true,
            }
        }
        if entry.unlogged {
            return;
        }
        self.voice.say(&Say::Log(Line {
            build: clipped(&entry.build),
            client,
            method: clipped(&method),
            path: clipped(&path),
            decision: entry.decision.into(),
            reason: clipped(&entry.reason),
            upstream: clipped(&entry.upstream),
            sha256: entry.sha256,
            bytes: entry.bytes,
            ms: t0.elapsed().as_millis() as u64,
        }));
    }

    /// The time left until `deadline`, and while the build of `token` goes
    /// on; an error once none is.
    fn left(&self, token: Option<&String>, deadline: Instant) -> io::Result<Duration> {
        if token.is_some_and(|t| self.builds().get(t).is_none_or(|b| b.ended)) {
            return Err(io::Error::other("the build ended"));
        }
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "out of time"))
    }

    /// The turn of the build of `token` to go upstream: one request does at
    /// a time, so one page is in memory, and a file asked for twice at once
    /// is fetched once.
    fn turn(&self, token: &String, deadline: Instant) -> Result<MutexGuard<'_, ()>, Fail> {
        loop {
            match self.upstream.try_lock() {
                Ok(turn) => return Ok(turn),
                Err(TryLockError::Poisoned(e)) => return Ok(e.into_inner()),
                Err(TryLockError::WouldBlock) => {}
            }
            self.left(Some(token), deadline)
                .map_err(|e| Fail::Upstream(e.to_string()))?;
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Adds a request's outcome to its build's summary.
    fn count(&self, entry: &Entry) {
        let mut builds = self.builds();
        let Some(b) = builds.get_mut(&entry.token) else {
            return;
        };
        let s = &mut b.summary;
        match entry.decision {
            "served" => s.served += 1,
            "hash-mismatch" => s.mismatches += 1,
            "upstream-error" => s.upstream_errors += 1,
            _ => s.denied += 1,
        }
    }

    fn route<'a>(
        &'a self,
        method: &str,
        path: &str,
        accept: &str,
        entry: &mut Entry,
        held: &mut Option<Held<'a>>,
        deadline: &mut Instant,
    ) -> Reply {
        if method != "GET" {
            entry.reason = "not a GET".into();
            return Reply::status(405, "only GET");
        }
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let Some((token, rest)) = path.strip_prefix('/').and_then(|p| p.split_once('/')) else {
            entry.reason = "no token".into();
            return Reply::status(403, "no build's token");
        };
        let lock = {
            let mut builds = self.builds();
            let live = builds
                .get_mut(token)
                .filter(|b| !b.ended && b.started.elapsed() < self.config.build_time);
            let Some(build) = live else {
                entry.reason = "no live build's token".into();
                return Reply::status(403, "no live build's token");
            };
            entry.build.clone_from(&build.name);
            entry.token = token.into();
            // Not `403`, which a builder takes for the end of its build.
            build.requests = build.requests.saturating_add(1);
            if build.requests > self.config.max_requests {
                entry.unlogged = build.requests > self.config.max_requests + 1;
                entry.reason = "too many requests: no more are logged".into();
                return Reply::status(503, "too many requests");
            }
            if build.connections >= self.config.max_connections {
                entry.reason = "too many connections".into();
                return Reply::status(503, "too many connections");
            }
            build.connections += 1;
            *deadline = (*deadline).min(build.started + self.config.build_time);
            build.lock.clone()
        };
        *held = Some(Held(self, token.to_string()));
        let json = accept.contains(JSON_PAGE);
        let parts: Vec<&str> = rest.split('/').collect();
        match parts.as_slice() {
            ["simple", ""] => {
                let names: Vec<(String, String)> = lock
                    .pins
                    .keys()
                    .map(|n| (n.clone(), format!("/{token}/simple/{n}/")))
                    .collect();
                entry.decision = "served";
                page(json, None, &names)
            }
            ["simple", project, ""] => match lock.pins.get(*project) {
                Some(pin) => self.project(project, pin, json, entry, *deadline),
                None => {
                    entry.reason = format!("`{project}` is not in the lockfile");
                    Reply::status(404, "not in the lockfile")
                }
            },
            ["files", sha, name] if lock.pins(sha) && is_filename(name) => {
                entry.sha256 = (*sha).into();
                self.file(sha, entry, *deadline)
            }
            ["files", ..] => {
                entry.reason = "a file the lockfile does not pin".into();
                Reply::status(404, "not pinned")
            }
            _ => {
                entry.reason = "not a path of the index".into();
                Reply::status(404, "not found")
            }
        }
    }

    /// The simple page of pinned project `project`.
    fn project(
        &self,
        project: &str,
        pin: &Pin,
        json: bool,
        entry: &mut Entry,
        deadline: Instant,
    ) -> Reply {
        let token = entry.token.clone();
        let files: Vec<(String, String)> = if self.offline {
            pin.hashes
                .iter()
                .filter_map(|sha| {
                    let name = fs::read_to_string(self.cached(sha).with_extension("name")).ok()?;
                    self.cached(sha).exists().then(|| (name, sha.clone()))
                })
                .collect()
        } else {
            let url = format!("{}{project}/", self.config.index);
            entry.upstream.clone_from(&url);
            let listed = self.turn(&token, deadline).and_then(|_turn| {
                let (response, at) = self.fetch(&url, JSON_PAGE, &token, deadline)?;
                let body = response.into_body().into_with_config().limit(MAX_PAGE);
                let page: Page = serde_json::from_reader(BufReader::new(body.reader()))
                    .map_err(|e| Fail::Upstream(format!("not a JSON simple page: {e}")))?;
                Ok((page, at))
            });
            let (page, at) = match listed {
                Ok(p) => p,
                Err(fail) => return fail_reply(fail, entry),
            };
            let mut found = Vec::new();
            for f in page.files {
                if let Some(sha) = f.hashes.sha256
                    && pin.hashes.contains(&sha)
                    && is_filename(&f.filename)
                {
                    found.push((f.filename, sha, resolve(&at, &f.url)));
                }
            }
            let mut builds = self.builds();
            if let Some(b) = builds.get_mut(&token) {
                for (name, sha, url) in &found {
                    b.seen.insert(sha.clone(), (url.clone(), name.clone()));
                }
            }
            found.into_iter().map(|(n, s, _)| (n, s)).collect()
        };
        entry.decision = "served";
        let links: Vec<(String, String)> = files
            .iter()
            .map(|(name, sha)| {
                (
                    name.clone(),
                    format!("/{token}/files/{sha}/{name}#sha256={sha}"),
                )
            })
            .collect();
        page(json, Some((project, &files)), &links)
    }

    fn cached(&self, sha: &str) -> PathBuf {
        self.dir.join("cache/sha256").join(sha)
    }

    /// File `sha`: from the cache, else from upstream once its hash
    /// matches.
    fn file(&self, sha: &str, entry: &mut Entry, deadline: Instant) -> Reply {
        let token = entry.token.clone();
        let path = self.cached(sha);
        if !path.exists() {
            if self.offline {
                entry.reason = "not in the cache (offline)".into();
                return Reply::status(404, "not in the cache");
            }
            let seen = self
                .builds()
                .get(&token)
                .and_then(|b| b.seen.get(sha).cloned());
            let Some((url, name)) = seen else {
                entry.reason = "not on a page this build read".into();
                return Reply::status(404, "not on a page this build read");
            };
            entry.upstream.clone_from(&url);
            let fetched = self.turn(&token, deadline).and_then(|_turn| {
                // Another request may have brought it meanwhile.
                match path.exists() {
                    true => Ok(()),
                    false => self.download(&url, sha, &token, deadline),
                }
            });
            match fetched {
                Ok(()) => {
                    let _ = fs::write(path.with_extension("name"), &name);
                }
                Err(fail) => return fail_reply(fail, entry),
            }
        }
        let name = fs::read_to_string(path.with_extension("name")).unwrap_or_default();
        match File::open(&path).and_then(|f| Ok((f.metadata()?.len(), f))) {
            Ok((len, f)) => {
                entry.decision = "served";
                if let Some(b) = self.builds().get_mut(&token) {
                    b.summary.files.insert((name, sha.into()));
                }
                Reply::File(f, len)
            }
            Err(e) => {
                entry.reason = format!("cache: {e}");
                Reply::status(502, "cache unreadable")
            }
        }
    }

    /// Streams `url` into the cache as `sha`, refusing it unless its
    /// SHA-256 is `sha` and it fits the size limit.
    fn download(
        &self,
        url: &str,
        sha: &str,
        token: &String,
        deadline: Instant,
    ) -> Result<(), Fail> {
        let (response, _) = self.fetch(url, "*/*", token, deadline)?;
        let max = self.config.max_file;
        if response.body().content_length().is_some_and(|n| n > max) {
            return Err(Fail::Denied(format!("over the size limit of {max} bytes")));
        }
        // Beside its place: Landlock's first version refuses a rename to
        // another directory. One of a name for each build is enough, since
        // its files come in turn.
        let build = hex(&Sha256::digest(token));
        let tmp = self.cached(&format!("{}.part", &build[..16]));
        let written = (|| {
            let mut out = File::create(&tmp).map_err(|e| Fail::Upstream(format!("cache: {e}")))?;
            let mut reader = response.into_body().into_reader();
            let (mut hasher, mut total, mut buf) = (Sha256::new(), 0u64, vec![0u8; 64 << 10]);
            loop {
                let n = reader
                    .read(&mut buf)
                    .map_err(|e| Fail::Upstream(e.to_string()))?;
                if n == 0 {
                    break;
                }
                self.left(Some(token), deadline)
                    .map_err(|e| Fail::Upstream(e.to_string()))?;
                total += n as u64;
                if total > max {
                    return Err(Fail::Denied(format!("over the size limit of {max} bytes")));
                }
                hasher.update(&buf[..n]);
                out.write_all(&buf[..n])
                    .map_err(|e| Fail::Upstream(format!("cache: {e}")))?;
            }
            let got = hex(&hasher.finalize());
            if got != sha {
                return Err(Fail::Mismatch(format!("its SHA-256 is {got}")));
            }
            out.sync_all()
                .and_then(|()| fs::rename(&tmp, self.cached(sha)))
                .map_err(|e| Fail::Upstream(format!("cache: {e}")))
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written
    }

    /// GETs `url` from upstream, following redirects only within the
    /// index's and the file host's origins, retrying a failure up to the
    /// configured number of times; returns the response and its URL.
    fn fetch(
        &self,
        url: &str,
        accept: &str,
        token: &String,
        deadline: Instant,
    ) -> Result<(ureq::http::Response<ureq::Body>, String), Fail> {
        let allowed = [origin(&self.config.index), origin(&self.config.files)];
        let mut last = Fail::Upstream(String::new());
        for _ in 0..=self.config.retries {
            let mut at = url.to_string();
            let mut hops = 0;
            let outcome = loop {
                if !allowed.contains(&origin(&at)) || origin(&at).is_none() {
                    return Err(Fail::Denied(format!("redirected to another host: {at}")));
                }
                // One deadline over every hop and retry, the body included.
                let left = self
                    .left(Some(token), deadline)
                    .map_err(|e| Fail::Upstream(e.to_string()))?;
                let request = self.agent.get(&at).header("Accept", accept);
                let request = request.config().timeout_global(Some(left)).build();
                let response = match request.call() {
                    Ok(r) => r,
                    Err(e) => break Fail::Upstream(e.to_string()),
                };
                let status = response.status().as_u16();
                if (300..400).contains(&status) {
                    let Some(next) = response
                        .headers()
                        .get("location")
                        .and_then(|l| l.to_str().ok())
                    else {
                        break Fail::Upstream(format!("{status} without a location"));
                    };
                    hops += 1;
                    if hops > MAX_HOPS {
                        break Fail::Upstream("too many redirects".into());
                    }
                    at = resolve(&at, next);
                    continue;
                }
                if status == 200 {
                    return Ok((response, at));
                }
                let fail = Fail::Upstream(format!("upstream answered {status}"));
                if status < 500 {
                    return Err(fail);
                }
                break fail;
            };
            last = outcome;
        }
        Err(last)
    }
}

fn fail_reply(fail: Fail, entry: &mut Entry) -> Reply {
    match fail {
        Fail::Denied(why) => {
            entry.decision = "denied";
            entry.reason = why;
        }
        Fail::Mismatch(why) => {
            entry.decision = "hash-mismatch";
            entry.reason = why;
        }
        Fail::Upstream(why) => {
            entry.decision = "upstream-error";
            entry.reason = why;
        }
    }
    Reply::status(502, &entry.reason.clone())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A simple page: the index (`project` none) or a project's, with its
/// files' names and hashes; `links` are the names and their URLs.
fn page(
    json: bool,
    project: Option<(&str, &[(String, String)])>,
    links: &[(String, String)],
) -> Reply {
    if json {
        let body = match project {
            None => json!({
                "meta": { "api-version": "1.0" },
                "projects": links.iter().map(|(n, _)| json!({ "name": n })).collect::<Vec<_>>(),
            }),
            Some((name, files)) => json!({
                "meta": { "api-version": "1.0" },
                "name": name,
                "files": files.iter().zip(links).map(|((n, sha), (_, url))| json!({
                    "filename": n,
                    "url": url,
                    "hashes": { "sha256": sha },
                })).collect::<Vec<_>>(),
            }),
        };
        return Reply::Bytes(200, JSON_PAGE, body.to_string().into_bytes());
    }
    let mut html = String::from("<!DOCTYPE html>\n<html><body>\n");
    for (name, url) in links {
        html.push_str(&format!(
            "<a href=\"{}\">{}</a><br>\n",
            escape(url),
            escape(name)
        ));
    }
    html.push_str("</body></html>\n");
    Reply::Bytes(200, "text/html", html.into_bytes())
}

/// `rhizo proxy`: serves the build of lockfile `lock` (as `build`) on
/// `listen` until its standard input closes, then ends it.
pub fn run(
    dir: &Path,
    lock: &Path,
    listen: SocketAddr,
    build: &str,
    terms: Terms,
) -> Result<(), String> {
    let text =
        fs::read_to_string(lock).map_err(|e| format!("cannot read {}: {e}", lock.display()))?;
    let lock = Lock::parse(&text).map_err(|e| format!("{}: {e}", lock.display()))?;
    let proxy = Proxy::start(
        Config::load()?,
        listen,
        &dir.join("proxy"),
        &crate::audit::dir(dir),
        terms,
    )?;
    if let Some(accepted) = proxy.accepted() {
        println!("{accepted}");
    }
    let token = proxy.register(build, lock)?;
    println!(
        "build {build}: index http://{}/{token}/simple/",
        proxy.addr()
    );
    println!("(close the standard input to end the build)");
    let _ = io::copy(&mut io::stdin(), &mut io::sink());
    let s = proxy.end(&token)?;
    println!(
        "build {build} ended: {} served, {} denied, {} hash mismatches, {} upstream errors",
        s.served, s.denied, s.mismatches, s.upstream_errors
    );
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::parent::Host;
    use super::*;
    use crate::image;
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use serde_json::Value;

    /// A test CA and the certificate of `127.0.0.1` and `localhost` it
    /// signed (test only, valid for a century).
    const CA: &[u8] = include_bytes!("../testdata/proxy/ca.pem");
    const CERT: &[u8] = include_bytes!("../testdata/proxy/upstream.pem");
    const KEY: &[u8] = include_bytes!("../testdata/proxy/upstream.key");

    /// A status, headers and a body.
    pub type Answer = (u16, Vec<(String, String)>, Vec<u8>);
    type Routes = HashMap<String, (u16, Vec<(String, String)>, Vec<u8>)>;

    /// A fake index over HTTPS on 127.0.0.1, answering `routes` by path.
    fn upstream(routes: impl FnOnce(u16) -> Routes) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let routes = routes(listener.local_addr().unwrap().port());
        serve_tls(listener, move |head| {
            let path = head.split_whitespace().nth(1).unwrap_or("");
            let none = || (404, Vec::new(), Vec::new());
            routes.get(path).cloned().unwrap_or_else(none)
        })
    }

    /// An HTTPS client that knows the test CA.
    pub fn client() -> ureq::Agent {
        let ca = CertificateDer::from_pem_slice(CA).unwrap();
        direct(&[crate::module::base64_encode(&ca)]).unwrap()
    }

    /// An HTTPS server on `listener`, of 127.0.0.1, that answers as `answer`
    /// says for the head of each request; its port.
    pub fn serve_tls(
        listener: TcpListener,
        answer: impl Fn(&str) -> Answer + Send + Sync + 'static,
    ) -> u16 {
        let port = listener.local_addr().unwrap().port();
        let answer = Arc::new(answer);
        let certs = vec![CertificateDer::from_pem_slice(CERT).unwrap()];
        let key = PrivateKeyDer::from_pem_slice(KEY).unwrap();
        #[allow(deprecated, reason = "the same provider as the proxy's")]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(certs, key)
                .unwrap(),
        );
        std::thread::spawn(move || {
            for tcp in listener.incoming().flatten() {
                let (config, answer) = (Arc::clone(&config), Arc::clone(&answer));
                std::thread::spawn(move || {
                    let conn = rustls::ServerConnection::new(config).unwrap();
                    let mut tls = rustls::StreamOwned::new(conn, tcp);
                    let mut head = Vec::new();
                    let mut byte = [0u8];
                    while !head.ends_with(b"\r\n\r\n") {
                        if tls.read(&mut byte).unwrap_or(0) == 0 {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let (status, headers, body) = answer(&head);
                    let mut out = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                        body.len()
                    );
                    for (k, v) in headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    let _ = tls.write_all(out.as_bytes());
                    let _ = tls.write_all(&body);
                    let _ = tls.flush();
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                });
            }
        });
        port
    }

    fn sha(bytes: &[u8]) -> String {
        hex(&Sha256::digest(bytes))
    }

    pub fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rhizo-proxy-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// GETs `path` from the proxy; the status and body.
    pub fn get(proxy: &Proxy, path: &str, accept: &str) -> (u16, Vec<u8>) {
        let mut s = TcpStream::connect(proxy.addr()).unwrap();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: proxy\r\nAccept: {accept}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        let end = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let status = String::from_utf8_lossy(&out[9..12]).parse().unwrap();
        (status, out[end + 4..].to_vec())
    }

    const GOOD: &[u8] = b"a pinned wheel";
    const OTHER_VERSION: &[u8] = b"version 2.0, not pinned";
    const BIG: &[u8] = &[7; 4096];

    /// A proxy in front of a fake index with project `demo`: version 1.0
    /// pinned (a good wheel, one served with other bytes than its pinned
    /// hash, one too big, one redirected to another host), version 2.0
    /// not; and its build's token.
    fn setup(tag: &str) -> (Proxy, String, PathBuf) {
        let bad_pin = sha(b"what the lockfile pins");
        let redirected = sha(b"redirected");
        let port = upstream(|port| {
            let file = |name: &str, sha: &str| {
                json!({
                    "filename": name,
                    "url": format!("/files/{name}"),
                    "hashes": { "sha256": sha },
                })
            };
            let page = json!({
                "meta": { "api-version": "1.0" },
                "name": "demo",
                "files": [
                    file("demo-1.0-py3-none-any.whl", &sha(GOOD)),
                    file("demo-2.0-py3-none-any.whl", &sha(OTHER_VERSION)),
                    file("demo-1.0-bad.whl", &bad_pin),
                    file("demo-1.0-big.whl", &sha(BIG)),
                    file("demo-1.0-moved.whl", &redirected),
                ],
            });
            let ok = |body: &[u8]| (200, Vec::new(), body.to_vec());
            let moved = vec![(
                "Location".to_string(),
                format!("https://localhost:{port}/files/demo-1.0-moved.whl"),
            )];
            HashMap::from([
                ("/simple/demo/".into(), ok(page.to_string().as_bytes())),
                ("/files/demo-1.0-py3-none-any.whl".into(), ok(GOOD)),
                ("/files/demo-2.0-py3-none-any.whl".into(), ok(OTHER_VERSION)),
                ("/files/demo-1.0-bad.whl".into(), ok(b"other bytes")),
                ("/files/demo-1.0-big.whl".into(), ok(BIG)),
                ("/files/demo-1.0-moved.whl".into(), (302, moved, Vec::new())),
            ])
        });
        let dir = temp(tag);
        let ca = dir.join("ca.pem");
        fs::write(&ca, CA).unwrap();
        let config = Config::parse(&format!(
            "index = \"https://127.0.0.1:{port}/simple/\"\n\
             files = \"https://127.0.0.1:{port}/\"\n\
             ca = \"{}\"\n\
             max_file_bytes = 1024\n",
            ca.display()
        ))
        .unwrap();
        let proxy = Proxy::start(
            config,
            "127.0.0.1:0".parse().unwrap(),
            &dir.join("proxy"),
            &dir.join("audit"),
            Terms::default(),
        )
        .unwrap();
        let lock = Lock::parse(&format!(
            "# pinned by hand\nDemo==1.0 \\\n    --hash=sha256:{} \\\n    --hash=sha256:{bad_pin} \\\n    --hash=sha256:{} --hash=sha256:{redirected}\n",
            sha(GOOD),
            sha(BIG)
        ))
        .unwrap();
        let token = proxy.register("demo-build", lock).unwrap();
        (proxy, token, dir)
    }

    fn file(token: &str, bytes: &[u8], name: &str) -> String {
        format!("/{token}/files/{}/{name}", sha(bytes))
    }

    fn log(dir: &Path) -> Vec<Value> {
        let path = dir
            .join("proxy")
            .join(format!("proxy-{}.jsonl", date(crate::keys::now())));
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// Whether the log gets a line that `is` so: it is the proxy's parent
    /// that writes it, a moment after the reply.
    fn logged(dir: &Path, is: impl Fn(&Value) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if log(dir).iter().any(&is) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// The test program, started as the proxy's process: before `main`, as
    /// `rhizo` does it before anything else, with one thread.
    #[used]
    #[unsafe(link_section = ".init_array")]
    static CHILD: extern "C" fn() = {
        extern "C" fn child() {
            let words: Vec<String> = std::env::args().skip(1).collect();
            match &words[..] {
                [command, given @ ..] if command == COMMAND => child::main(given),
                [command, given @ ..] if command == crate::gate::COMMAND => {
                    crate::gate::serve(given)
                }
                [command, args @ ..] if command == crate::confine::tests::COMMAND => {
                    crate::confine::tests::run(args)
                }
                [command] if command == image::reader::COMMAND => image::reader::main(),
                [command] if command.starts_with(image::reader::tests::FAULT) => {
                    let fault = &command[image::reader::tests::FAULT.len()..];
                    image::reader::tests::fault(fault)
                }
                [command, given @ ..] if command.starts_with("__test-") => {
                    faults::run(command, given)
                }
                _ => {}
            }
        }
        child
    };

    pub const OFFLINE: Terms = Terms {
        offline: true,
        open_files: false,
    };

    /// This host, the proxy's process running `command`.
    pub fn host(command: &'static str) -> Host {
        Host {
            command,
            answer: Duration::from_secs(60),
            keeps_files: crate::confine::keeps_files(),
        }
    }

    /// Processes that do not do what the proxy's should.
    mod faults {
        use super::*;
        use std::os::fd::{FromRawFd, OwnedFd};
        use std::os::unix::net::UnixStream;

        pub fn run(command: &str, given: &[String]) -> ! {
            let fault = &command["__test-".len()..];
            if fault == "parent" {
                let dir = Path::new(&given[1]);
                let listen = "127.0.0.1:0".parse().unwrap();
                let started = Proxy::launch(
                    Config::default(),
                    listen,
                    dir,
                    &dir.join("audit"),
                    OFFLINE,
                    host(if given[0] == COMMAND {
                        COMMAND
                    } else {
                        "__test-deaf"
                    }),
                );
                std::thread::sleep(Duration::from_secs(120));
                drop(started);
            } else if fault == "deaf" {
                // As the proxy's: nothing it gives up spares it the signal.
                crate::confine::confine(None).unwrap();
                std::thread::sleep(Duration::from_secs(120));
            } else if fault == "held" {
                // What it holds, as its last word.
                let given = child::take(given).unwrap();
                let held: Vec<String> = fs::read_dir("/proc/self/fd")
                    .unwrap()
                    .filter_map(|e| fs::read_link(e.ok()?.path()).ok())
                    .map(|to| to.to_string_lossy().into_owned())
                    .collect();
                let [orders, _, _] = given;
                let text = serde_json::to_string(&Say::Failed(held.join(" "))).unwrap();
                writeln!(UnixStream::from(orders), "{text}").unwrap();
            } else {
                misbehave(fault, given);
            }
            std::process::exit(0);
        }

        /// Waits until something was sent to `socket`, and leaves it there:
        /// the other end then reads a reset, not an end.
        fn unread(socket: &UnixStream) {
            use std::os::fd::AsRawFd;
            let mut poll = libc::pollfd {
                fd: socket.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `poll` is one entry, writable through the call.
            assert_eq!(unsafe { libc::poll(&raw mut poll, 1, 60_000) }, 1);
        }

        /// Starts and takes a build as it should, then does `fault`.
        fn misbehave(fault: &str, given: &[String]) {
            let [orders, mut asks] = [0, 1].map(|i| {
                // SAFETY: the parent gave this process the descriptor.
                UnixStream::from(unsafe { OwnedFd::from_raw_fd(given[i].parse().unwrap()) })
            });
            let mut to = orders.try_clone().unwrap();
            let mut from = BufReader::new(orders);
            let mut say = |text: &str| {
                let _ = to.write_all(text.as_bytes());
            };
            let mut order = || from.read_line(&mut String::new()).unwrap();
            order();
            say("\"Ready\"\n");
            if fault == "unread" {
                std::thread::sleep(Duration::from_secs(120));
            }
            if fault == "unheard" {
                return unread(from.get_ref());
            }
            order();
            say("\"Registered\"\n");
            let line = |path: &str, more: &str| {
                format!(
                    "{{\"Log\":{{\"build\":\"\",\"client\":\"\",\"method\":\"\",\"path\":\"{path}\",\
                     \"decision\":\"\",\"reason\":\"\",\"upstream\":\"\",\"sha256\":\"\",\"bytes\":0,\
                     \"ms\":0{more}}}}}\n"
                )
            };
            match fault {
                "ends" => return,
                "unanswered" => {
                    asks.write_all(b"i").unwrap();
                    unread(&asks);
                    drop(asks);
                    // The parent hears of this end before the other.
                    std::thread::sleep(Duration::from_millis(200));
                    return;
                }
                "garbage" => say("\u{1b}[2J garbage\n"),
                "field" => say(&line("", ",\"more\":1")),
                "endless" => (0..3).for_each(|_| say(&"x".repeat(1 << 20))),
                "long" => say(&line(&"x".repeat(MAX_TEXT + 100), "")),
                "much" => (0..2000).for_each(|_| say(&line("", ""))),
                "answer" => {
                    order();
                    say("\"Ready\"\n");
                }
                "unasked" => say(&"\"Ready\"\n".repeat(2)),
                "file" => {
                    order();
                    say("{\"Ended\":{\"served\":1,\"denied\":0,\"mismatches\":0,\
                         \"upstream_errors\":0,\"files\":[[\"a.whl\",\"bb\"]]}}\n");
                }
                "host" => asks.write_all(b"x").unwrap(),
                "connections" => {
                    for _ in 0..=1000 {
                        let mut head = [0; 2];
                        if asks.write_all(b"i").is_err() || asks.read_exact(&mut head).is_err() {
                            break;
                        }
                        asks.read_exact(&mut vec![0; head[1].into()]).unwrap();
                    }
                }
                other => panic!("no fault {other}"),
            }
            std::thread::sleep(Duration::from_secs(120));
        }
    }

    #[test]
    fn proxy_serves_pinned_files_only_and_from_the_cache_offline() {
        let (proxy, token, dir) = setup("serves");
        let (status, html) = get(&proxy, &format!("/{token}/simple/demo/"), "text/html");
        let html = String::from_utf8(html).unwrap();
        assert_eq!(status, 200);
        assert!(html.contains("demo-1.0-py3-none-any.whl"));
        assert!(
            !html.contains("demo-2.0"),
            "an unpinned version is not listed"
        );
        let (status, page) = get(&proxy, &format!("/{token}/simple/demo/"), JSON_PAGE);
        let page: Value = serde_json::from_slice(&page).unwrap();
        assert_eq!(status, 200);
        assert_eq!(page["files"].as_array().unwrap().len(), 4);
        let good = file(&token, GOOD, "demo-1.0-py3-none-any.whl");
        assert_eq!(get(&proxy, &good, "*/*"), (200, GOOD.to_vec()));
        let summary = proxy.end(&token).unwrap();
        assert_eq!((summary.served, summary.denied), (3, 0));
        // Offline, from the cache alone.
        let offline = Proxy::start(
            Config::default(),
            "127.0.0.1:0".parse().unwrap(),
            &dir.join("proxy"),
            &dir.join("audit"),
            OFFLINE,
        )
        .unwrap();
        let lock = Lock::parse(&format!("demo==1.0 --hash=sha256:{}\n", sha(GOOD))).unwrap();
        let token = offline.register("offline", lock).unwrap();
        let (status, html) = get(&offline, &format!("/{token}/simple/demo/"), "text/html");
        assert_eq!(status, 200);
        assert!(
            String::from_utf8(html)
                .unwrap()
                .contains("demo-1.0-py3-none-any.whl")
        );
        let good = file(&token, GOOD, "demo-1.0-py3-none-any.whl");
        assert_eq!(get(&offline, &good, "*/*"), (200, GOOD.to_vec()));
        assert_eq!(offline.end(&token).unwrap().served, 2);
        assert!(logged(&dir, |l| l["decision"] == "served"
            && l["sha256"] == sha(GOOD).as_str()
            && l["build"] == "demo-build"));
        let report = crate::audit::verify(&dir.join("audit")).unwrap();
        assert_eq!((report.records, report.problems), (2, Vec::<String>::new()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxy_refuses_projects_and_versions_off_the_lockfile() {
        let (proxy, token, dir) = setup("off-list");
        assert_eq!(
            get(&proxy, &format!("/{token}/simple/numpy/"), "text/html").0,
            404
        );
        get(&proxy, &format!("/{token}/simple/demo/"), "text/html");
        let v2 = file(&token, OTHER_VERSION, "demo-2.0-py3-none-any.whl");
        assert_eq!(get(&proxy, &v2, "*/*").0, 404);
        assert_eq!(proxy.end(&token).unwrap().denied, 2);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxy_refuses_a_wrong_hash_before_serving_a_byte() {
        let (proxy, token, dir) = setup("hash");
        get(&proxy, &format!("/{token}/simple/demo/"), "text/html");
        let bad = format!(
            "/{token}/files/{}/demo-1.0-bad.whl",
            sha(b"what the lockfile pins")
        );
        let (status, body) = get(&proxy, &bad, "*/*");
        assert_eq!(status, 502);
        assert!(!body.windows(11).any(|w| w == b"other bytes"));
        assert!(
            !dir.join("proxy/cache/sha256")
                .join(sha(b"what the lockfile pins"))
                .exists()
        );
        assert_eq!(proxy.end(&token).unwrap().mismatches, 1);
        assert!(logged(&dir, |l| l["decision"] == "hash-mismatch"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxy_refuses_a_redirect_to_another_host() {
        let (proxy, token, dir) = setup("redirect");
        get(&proxy, &format!("/{token}/simple/demo/"), "text/html");
        let moved = file(&token, b"redirected", "demo-1.0-moved.whl");
        assert_eq!(get(&proxy, &moved, "*/*").0, 502);
        assert!(logged(&dir, |l| {
            l["reason"]
                .as_str()
                .unwrap()
                .starts_with("redirected to another host")
        }));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxy_refuses_a_missing_or_dead_token() {
        let (proxy, token, dir) = setup("token");
        assert_eq!(get(&proxy, "/simple/demo/", "text/html").0, 403);
        assert_eq!(get(&proxy, "/0123/simple/demo/", "text/html").0, 403);
        assert_eq!(
            get(&proxy, &format!("/{token}/simple/demo/"), "text/html").0,
            200
        );
        proxy.end(&token).unwrap();
        // Once the install ended, its token is dead.
        assert_eq!(
            get(&proxy, &format!("/{token}/simple/demo/"), "text/html").0,
            403
        );
        assert!(proxy.end(&token).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxy_refuses_a_file_over_the_size_limit() {
        let (proxy, token, dir) = setup("size");
        get(&proxy, &format!("/{token}/simple/demo/"), "text/html");
        let big = file(&token, BIG, "demo-1.0-big.whl");
        assert_eq!(get(&proxy, &big, "*/*").0, 502);
        assert!(!dir.join("proxy/cache/sha256").join(sha(BIG)).exists());
        let _ = fs::remove_dir_all(dir);
    }

    /// An offline proxy with `config`, `len` bytes in its cache as the one
    /// file of a build, and that file's path.
    pub fn cached(tag: &str, config: Config, len: usize) -> (Proxy, String, PathBuf) {
        let dir = temp(tag);
        // Hashed when it came into the cache, not again.
        let sha = "a".repeat(64);
        let at = dir.join("proxy/cache/sha256").join(&sha);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(&at, vec![7; len]).unwrap();
        fs::write(at.with_extension("name"), "demo.whl").unwrap();
        let listen = "127.0.0.1:0".parse().unwrap();
        let (kept, audit) = (dir.join("proxy"), dir.join("audit"));
        let proxy = Proxy::start(config, listen, &kept, &audit, OFFLINE).unwrap();
        let lock = Lock::parse(&format!("demo==1.0 --hash=sha256:{sha}\n")).unwrap();
        let token = proxy.register("demo", lock).unwrap();
        let path = format!("/{token}/files/{sha}/demo.whl");
        (proxy, path, dir)
    }

    /// A client that asked for `path`, if the proxy did not close it first.
    pub fn ask(proxy: &Proxy, path: &str) -> TcpStream {
        let mut s = TcpStream::connect(proxy.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let _ = write!(s, "GET {path} HTTP/1.1\r\n\r\n");
        s
    }

    /// More than the sockets between a client and the proxy hold.
    const LARGE: usize = 32 << 20;

    #[test]
    fn proxy_counts_a_request_until_its_file_is_taken() {
        let config = Config {
            max_connections: 1,
            ..Config::default()
        };
        let (proxy, path, dir) = cached("counted", config, LARGE);
        let mut slow = ask(&proxy, &path);
        slow.read_exact(&mut [0]).unwrap();
        assert_eq!(get(&proxy, &path, "*/*").0, 503, "the first is not over");
        let mut rest = Vec::new();
        slow.read_to_end(&mut rest).unwrap();
        assert!(rest.len() > LARGE, "the first gets all of it");
        let deadline = Instant::now() + Duration::from_secs(20);
        while get(&proxy, &path, "*/*").0 != 200 {
            assert!(Instant::now() < deadline, "its place is not given back");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxy_holds_a_bounded_number_of_clients() {
        let config = Config {
            max_clients: 2,
            ..Config::default()
        };
        let (proxy, path, dir) = cached("clients", config, 1);
        let silent = [(); 2].map(|()| TcpStream::connect(proxy.addr()).unwrap());
        let mut third = ask(&proxy, &path);
        let closed = match third.read(&mut [0]) {
            Ok(n) => n == 0,
            Err(e) => !matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ),
        };
        assert!(closed, "a third is served");
        drop(silent);
        let deadline = Instant::now() + Duration::from_secs(20);
        while ask(&proxy, &path).read(&mut [0]).ok() != Some(1) {
            assert!(Instant::now() < deadline, "their places are not given back");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxy_lets_go_of_a_client_that_stalls() {
        let config = Config {
            idle: Duration::from_millis(200),
            ..Config::default()
        };
        let (proxy, path, dir) = cached("stalls", config, LARGE);
        // One asks for nothing, one takes nothing of what it asked for.
        let mut silent = TcpStream::connect(proxy.addr()).unwrap();
        silent
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut reply = String::new();
        silent
            .read_to_string(&mut reply)
            .expect("the proxy still waits for its request");
        assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
        let mut full = ask(&proxy, &path);
        let deadline = Instant::now() + Duration::from_secs(20);
        while log(&dir).len() < 2 {
            assert!(Instant::now() < deadline, "the proxy still sends");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut got = Vec::new();
        let _ = full.read_to_end(&mut got);
        assert!(got.len() < LARGE, "the rest was not sent");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxy_gives_a_whole_request_one_deadline() {
        let config = Config {
            idle: Duration::from_millis(500),
            ..Config::default()
        };
        let (proxy, _, dir) = cached("deadline", config, 1);
        let mut slow = TcpStream::connect(proxy.addr()).unwrap();
        let t0 = Instant::now();
        // A byte well within `idle`, for forty times as long.
        while log(&dir).is_empty() {
            assert!(t0.elapsed() < Duration::from_secs(20), "it is still heard");
            let _ = slow.write_all(b"G");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(t0.elapsed() >= Duration::from_millis(500), "too soon");
        let _ = fs::remove_dir_all(dir);
    }

    /// A client that takes a little at a time, always within `idle`, does
    /// not keep its place past the request's deadline.
    #[test]
    fn proxy_ends_a_reply_taken_too_slowly() {
        let config = Config {
            request_time: Duration::from_millis(500),
            ..Config::default()
        };
        let (proxy, path, dir) = cached("slowly", config, LARGE);
        let mut slow = ask(&proxy, &path);
        let t0 = Instant::now();
        while log(&dir).is_empty() {
            assert!(t0.elapsed() < Duration::from_secs(20), "it is still sent");
            let _ = slow.read(&mut [0; 4096]);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(t0.elapsed() >= Duration::from_millis(500), "too soon");
        let _ = fs::remove_dir_all(dir);
    }

    /// The end of a build ends the replies it is still taking.
    #[test]
    fn proxy_stops_serving_a_build_that_ended() {
        let (proxy, path, dir) = cached("ended", Config::default(), LARGE);
        let mut taking = ask(&proxy, &path);
        taking.read_exact(&mut [0]).unwrap();
        proxy.end(path.split('/').nth(1).unwrap()).unwrap();
        let mut rest = Vec::new();
        let _ = taking.read_to_end(&mut rest);
        assert!(rest.len() < LARGE, "all of it was sent");
        let _ = fs::remove_dir_all(dir);
    }

    /// A build longer than it may be is an error, not a build that ended.
    #[test]
    fn proxy_fails_a_build_past_its_time() {
        let config = Config {
            build_time: Duration::from_millis(1),
            ..Config::default()
        };
        let (proxy, path, dir) = cached("late", config, 1);
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(get(&proxy, &path, "*/*").0, 403);
        let e = proxy.end(path.split('/').nth(1).unwrap()).unwrap_err();
        assert!(e.contains("took longer"), "{e}");
        let _ = fs::remove_dir_all(dir);
    }

    /// A download that a killed proxy left goes with the next proxy; one that
    /// another may be writing stays, as whole files do.
    #[test]
    fn proxy_sweeps_unfinished_downloads() {
        let dir = temp("sweep");
        let kept = dir.join("proxy/cache/sha256");
        fs::create_dir_all(&kept).unwrap();
        let config = Config::default();
        let old = std::time::SystemTime::now() - config.build_time - Duration::from_secs(60);
        for (name, age) in [
            ("old.part", Some(old)),
            ("new.part", None),
            ("old", Some(old)),
        ] {
            let file = File::create(kept.join(name)).unwrap();
            if let Some(t) = age {
                file.set_modified(t).unwrap();
            }
        }
        let listen = "127.0.0.1:0".parse().unwrap();
        let (state, audit) = (dir.join("proxy"), dir.join("audit"));
        let _proxy = Proxy::start(config, listen, &state, &audit, OFFLINE).unwrap();
        let left = |name: &str| kept.join(name).exists();
        assert_eq!(
            [left("old.part"), left("new.part"), left("old")],
            [false, true, true]
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// What a client can make the log hold is bounded: requests with no
    /// live token, a build's requests, and the length of each line.
    #[test]
    fn proxy_bounds_its_log() {
        let config = Config {
            max_requests: 3,
            max_strangers: 2,
            ..Config::default()
        };
        let (proxy, path, dir) = cached("log", config, 1);
        let long = format!("/none/{}", "\u{1}".repeat(7000));
        for _ in 0..5 {
            assert_eq!(get(&proxy, &long, "*/*").0, 403);
        }
        let statuses: Vec<u16> = (0..6).map(|_| get(&proxy, &path, "*/*").0).collect();
        assert_eq!(statuses, [200, 200, 200, 503, 503, 503]);
        // The last line comes after its request's reply.
        let deadline = Instant::now() + Duration::from_secs(20);
        while log(&dir).len() < 7 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let lines = log(&dir);
        let of = |build: &str| lines.iter().filter(|l| l["build"] == build).count();
        assert_eq!((of(""), of("demo")), (3, 4), "{lines:?}");
        assert!(lines.iter().all(|l| l.to_string().len() < 8 * MAX_TEXT));
        let summary = proxy.end(path.split('/').nth(1).unwrap()).unwrap();
        assert_eq!((summary.served, summary.denied), (3, 3));
        let _ = fs::remove_dir_all(dir);
    }

    /// An index that accepts and never answers: `accepted` counts the
    /// connections it got, and `both` those that came while another stayed
    /// open for half of `request_time`.
    fn silent_index(
        tag: &str,
        request_time: Duration,
    ) -> (Proxy, String, PathBuf, [Arc<AtomicU32>; 2]) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let counts = [(); 2].map(|()| Arc::new(AtomicU32::new(0)));
        let [accepted, both] = counts.clone();
        std::thread::spawn(move || {
            let mut last: Option<TcpStream> = None;
            for s in listener.incoming().flatten() {
                accepted.fetch_add(1, Ordering::Relaxed);
                if let Some(mut last) = last.replace(s) {
                    // The end of a connection may be seen after the next.
                    last.set_read_timeout(Some(request_time / 2)).unwrap();
                    if last
                        .read_to_end(&mut Vec::new())
                        .is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock)
                    {
                        both.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        });
        let dir = temp(tag);
        let ca = dir.join("ca.pem");
        fs::write(&ca, CA).unwrap();
        let config = Config {
            index: format!("https://127.0.0.1:{port}/simple/"),
            files: format!("https://127.0.0.1:{port}/"),
            ca: Some(ca),
            request_time,
            ..Config::default()
        };
        let listen = "127.0.0.1:0".parse().unwrap();
        let (kept, audit) = (dir.join("proxy"), dir.join("audit"));
        let proxy = Proxy::start(config, listen, &kept, &audit, Terms::default()).unwrap();
        let lock = format!("demo==1.0 --hash=sha256:{}\n", "a".repeat(64));
        let token = proxy.register("demo", Lock::parse(&lock).unwrap()).unwrap();
        (proxy, token, dir, counts)
    }

    /// One deadline covers a request's retries.
    #[test]
    fn proxy_gives_up_on_a_silent_index() {
        let (proxy, token, dir, [accepted, _]) = silent_index("silent", Duration::from_millis(600));
        let t0 = Instant::now();
        let mut reply = ask(&proxy, &format!("/{token}/simple/demo/"));
        reply.read_to_end(&mut Vec::new()).unwrap();
        let took = t0.elapsed();
        assert!(took < Duration::from_secs(10), "{took:?}");
        assert_eq!(accepted.load(Ordering::Relaxed), 1);
        let _ = fs::remove_dir_all(dir);
    }

    /// Requests go upstream one at a time, and wait for their turn no longer
    /// than their own deadline.
    #[test]
    fn proxy_goes_upstream_one_request_at_a_time() {
        let (proxy, token, dir, [accepted, both]) = silent_index("turns", Duration::from_secs(2));
        let page = format!("/{token}/simple/demo/");
        let t0 = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| ask(&proxy, &page).read_to_end(&mut Vec::new()));
            }
        });
        let took = t0.elapsed();
        assert!(took < Duration::from_secs(7), "{took:?}");
        // A request that came last may have a moment left for its turn.
        assert!((1..=4).contains(&accepted.load(Ordering::Relaxed)));
        assert_eq!(both.load(Ordering::Relaxed), 0);
        let _ = fs::remove_dir_all(dir);
    }

    /// Only the fields used are kept of a page, and a page that lacks them
    /// is refused, not held as a tree of values.
    #[test]
    fn proxy_reads_only_what_it_uses_of_a_page() {
        let page = |text: &str| serde_json::from_str::<Page>(text).map(|p| p.files.len());
        let file = r#"{"filename":"a.whl","url":"u","hashes":{"sha256":"x"},"size":{"a":[1]}}"#;
        let whole = format!(r#"{{"meta":{{"x":[[],{{}}]}},"files":[{file}]}}"#);
        assert_eq!(page(&whole).unwrap(), 1);
        assert!(page(r#"{"files":[{},{}]}"#).is_err());
        assert!(page(r#"{"name":"demo"}"#).is_err());
    }

    #[test]
    fn proxy_listens_on_no_unspecified_address() {
        let dir = temp("listen");
        let refused = Proxy::start(
            Config::default(),
            "0.0.0.0:0".parse().unwrap(),
            &dir,
            &dir.join("audit"),
            OFFLINE,
        );
        assert!(refused.is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn proxy_lockfiles_are_read() {
        let h = "a".repeat(64);
        let lock = Lock::parse(&format!(
            "# comment\nNumPy==2.1.0 --hash=sha256:{h} # trailing\nzope.interface==7.0 \\\n  --hash=sha256:{h}\n"
        ))
        .unwrap();
        assert_eq!(
            lock.pins.keys().collect::<Vec<_>>(),
            ["numpy", "zope-interface"]
        );
        assert_eq!(lock.pins["numpy"].version, "2.1.0");
        for bad in [
            "numpy>=2\n".to_string(),
            "numpy==2.1.0\n".into(),
            format!("numpy==2.1.0 --hash=md5:{h}\n"),
            format!("numpy==2.1.0 --hash=sha256:{}\n", "g".repeat(64)),
            format!("numpy==2 --hash=sha256:{h}\nNumPy==2 --hash=sha256:{h}\n"),
        ] {
            assert!(Lock::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn proxy_configuration_is_read() {
        let c = Config::parse(
            "# a mirror\nindex = \"https://mirror.example/simple/\"\nfiles = \"https://mirror.example:8443/\"\nbuild_secs = 60\n",
        )
        .unwrap();
        assert_eq!(c.index, "https://mirror.example/simple/");
        assert_eq!(c.build_time, Duration::from_secs(60));
        assert!(Config::parse("index = \"http://plain.example/simple/\"\n").is_err());
        assert!(Config::parse("port = 3\n").is_err());
        assert_eq!(
            origin("https://Files.Example/x"),
            Some("files.example:443".into())
        );
        assert_eq!(origin("https://u@evil/x"), None);
        assert_eq!(
            resolve("https://h:1/simple/demo/", "../../files/a.whl"),
            "https://h:1/simple/demo/../../files/a.whl"
        );
        assert_eq!(
            resolve("https://h:1/simple/demo/", "/f/a.whl"),
            "https://h:1/f/a.whl"
        );
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(1_766_275_200), "2025-12-21");
    }
}
