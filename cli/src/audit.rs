//! The host's audit log (design D18 of `add-cell-hierarchy`): the
//! background server appends each record the kernel sends as one JSON
//! line to `<state>/audit/audit-<n>.jsonl`, and each line carries the
//! SHA-256 of the line before it, across files and boots. `rhizo audit
//! verify` walks that chain; `rhizo audit tail` shows the records.
//!
//! A file starts with a line naming its boot and the file before it. A
//! new file starts at each `rhizo up`, and when one reaches
//! [`FILE_MAX`]. `audit/head` holds the last line's file and hash, so
//! that cutting the end of the log, or editing its last line, shows too.
//! `audit/lock` keeps `verify` from reading a line without the head that
//! follows it: the server holds it while it writes the two, `verify`
//! while it reads the log.

use rhizo_control::audit::{Kind, Record};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Bytes of a file after which the next record starts another.
const FILE_MAX: u64 = 64 << 20;
/// The hash before the first line.
const ZERO: [u8; 32] = [0; 32];

/// SHA-256 (FIPS 180-4) of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::default();
    hasher.update(data);
    hasher.finish()
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256 fed in pieces, for files too large to read at once (a model's
/// weights, `accel`).
#[derive(Debug, Clone)]
pub struct Sha256 {
    h: [u32; 8],
    block: [u8; 64],
    fill: usize,
    len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0; 64],
            fill: 0,
            len: 0,
        }
    }
}

impl Sha256 {
    /// Hashes `data` after what came before.
    pub fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        while !data.is_empty() {
            let n = (64 - self.fill).min(data.len());
            self.block[self.fill..self.fill + n].copy_from_slice(&data[..n]);
            self.fill += n;
            data = &data[n..];
            if self.fill == 64 {
                self.compress();
                self.fill = 0;
            }
        }
    }

    /// The digest of everything hashed.
    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.len * 8;
        self.update(&[0x80]);
        while self.fill != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0; 32];
        for (chunk, word) in out.chunks_exact_mut(4).zip(self.h) {
            chunk.copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self) {
        let mut w = [0u32; 64];
        for (i, word) in self.block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            (hh, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
        }
        for (x, y) in self.h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The audit directory of the state directory `state`.
pub fn dir(state: &Path) -> PathBuf {
    state.join("audit")
}

/// The log's files, oldest first.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<(u64, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let n = name.strip_prefix("audit-")?.strip_suffix(".jsonl")?;
            Some((n.parse().ok()?, e.path()))
        })
        .collect();
    files.sort();
    files.into_iter().map(|(_, p)| p).collect()
}

fn name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The log, as the background server appends to it.
#[derive(Debug)]
pub struct Log {
    dir: PathBuf,
    boot: u64,
    file: File,
    path: PathBuf,
    index: u64,
    size: u64,
    /// The hash of the last line.
    last: [u8; 32],
    /// The number of the kernel's last record here, 0 if none.
    seq: u64,
    /// The server connected to the kernel again after it.
    reconnected: bool,
    /// Lines written since the last sync, and when that was.
    unsynced: bool,
    synced: Instant,
}

impl Log {
    /// Opens the log in `dir` for the VM booted at `boot` (seconds since
    /// the epoch): a new file, chained to the last line of the one before.
    pub fn open(dir: &Path, boot: u64) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        // From the last line read to the first one written: the host may
        // append a record of its own at any time ([`append_host`]).
        let _lock = locked(dir)?;
        let before = files(dir).pop();
        let (index, last) = match &before {
            None => (0, ZERO),
            Some(path) => {
                let text =
                    fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
                let line = text
                    .split(|&b| b == b'\n')
                    .rev()
                    .find(|l| !l.is_empty())
                    .unwrap_or_default();
                let index = name(path)
                    .trim_start_matches("audit-")
                    .trim_end_matches(".jsonl")
                    .parse::<u64>()
                    .unwrap_or(0);
                (index + 1, if line.is_empty() { ZERO } else { sha256(line) })
            }
        };
        let after = before.as_deref().map(name).unwrap_or_default();
        let mut log = Self::create(dir, boot, index, last)?;
        log.start(&after)?;
        Ok(log)
    }

    /// A new file of the log, the lock held.
    fn create(dir: &Path, boot: u64, index: u64, last: [u8; 32]) -> Result<Self, String> {
        let path = dir.join(format!("audit-{index:06}.jsonl"));
        let file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
        Ok(Log {
            dir: dir.to_path_buf(),
            boot,
            file,
            path,
            index,
            size: 0,
            last,
            seq: 0,
            reconnected: false,
            unsynced: false,
            synced: Instant::now(),
        })
    }

    /// Writes the first line of a file: its boot and the file before.
    fn start(&mut self, after: &str) -> Result<(), String> {
        self.line(json!({ "start": { "boot": self.boot, "after": after } }))
    }

    /// Appends `record`, before anyone hears of it.
    pub fn append(&mut self, record: &Record) -> Result<(), String> {
        let _lock = locked(&self.dir)?;
        let full = self.size >= FILE_MAX;
        self.join();
        if full {
            let after = name(&self.path);
            self.sync();
            *self = Log {
                seq: self.seq,
                reconnected: self.reconnected,
                ..Self::create(&self.dir, self.boot, self.index + 1, self.last)?
            };
            self.start(&after)?;
        }
        let missing = record.seq.saturating_sub(self.seq + 1 + record.dropped);
        if self.reconnected && missing > 0 {
            self.line(json!({ "host": {
                "kind": "records-lost",
                "after": self.seq,
                "before": record.seq,
                "count": missing,
            } }))?;
        }
        self.reconnected = false;
        self.line(json!({
            "seq": record.seq,
            "ns": record.ns,
            "kind": record.kind.as_str(),
            "cell": record.cell,
            "domain": record.domain,
            "count": record.count,
            "dropped": record.dropped,
            "detail": String::from_utf8_lossy(&record.detail),
        }))?;
        self.seq = record.seq;
        Ok(())
    }

    /// The server lost its connection to the kernel and has another: says so,
    /// and after which record some may be lost. If the kernel's next one shows
    /// that they are, [`append`](Self::append) says between which two.
    pub fn reconnected(&mut self) -> Result<(), String> {
        self.reconnected = true;
        let after = self.seq;
        append_host(&self.dir, &json!({ "kind": "reconnected", "after": after }))
    }

    /// Takes up a record of its own the host appended to this file
    /// ([`append_host`]), the lock held.
    fn join(&mut self) {
        if let Some((file, last)) = head(&self.dir)
            && file == name(&self.path)
        {
            self.last = last;
            self.size = self.file.metadata().map_or(self.size, |m| m.len());
        }
    }

    /// Writes `value` chained to the line before it (its `prev`) and the
    /// head that names it, the lock held.
    fn line(&mut self, mut value: Value) -> Result<(), String> {
        value["prev"] = json!(hex(&self.last));
        let line = value.to_string();
        self.last = put(&self.dir, &self.path, &mut self.file, &line)?;
        self.size += line.len() as u64 + 1;
        self.unsynced = true;
        Ok(())
    }

    /// Whether lines wait to be synced to the disk.
    pub fn unsynced(&self) -> bool {
        self.unsynced
    }

    /// Syncs what was written if a second passed since the last time.
    pub fn sync_due(&mut self) {
        if self.unsynced && self.synced.elapsed() >= Duration::from_secs(1) {
            self.sync();
        }
    }

    /// Syncs what was written to the disk.
    pub fn sync(&mut self) {
        let _ = self.file.sync_data();
        (self.unsynced, self.synced) = (false, Instant::now());
    }
}

/// The lock of `dir`, the log's among others, held until the file returned is
/// dropped.
pub fn locked(dir: &Path) -> Result<File, String> {
    let lock = dir.join("lock");
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock)
        .and_then(|l| l.lock().map(|()| l))
        .map_err(|e| format!("cannot lock {}: {e}", lock.display()))
}

/// Appends `line` to `out`, the log's file at `path`, and makes the head
/// name it, the lock held; its hash. Both or neither, so that a full disk
/// leaves no part of a line for the next one to follow, nor a line the
/// head does not name: what may need room comes first, the head last.
fn put(dir: &Path, path: &Path, out: &mut File, line: &str) -> Result<[u8; 32], String> {
    let last = sha256(line.as_bytes());
    let new = dir.join("head.new");
    let at = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    let before = out.metadata().map_err(at)?.len();
    fs::write(&new, format!("{} {}\n", name(path), hex(&last)))
        .and_then(|()| out.write_all(format!("{line}\n").as_bytes()))
        .and_then(|()| fs::rename(&new, dir.join("head")))
        .map_err(|e| {
            let _ = out.set_len(before);
            at(e)
        })?;
    Ok(last)
}

/// The file `audit/head` names and the hash of its last line.
fn head(dir: &Path) -> Option<(String, [u8; 32])> {
    let text = fs::read_to_string(dir.join("head")).ok()?;
    let (file, hash) = text.trim().split_once(' ')?;
    let mut last = ZERO;
    for (i, out) in last.iter_mut().enumerate() {
        *out = u8::from_str_radix(hash.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    (hash.len() == 64).then(|| (file.to_string(), last))
}

/// Appends a record the host makes itself (`record`, under `host`),
/// chained like the kernel's: to the file the head names, the lock held,
/// or to a new file when the log has none.
pub fn append_host(dir: &Path, record: &Value) -> Result<(), String> {
    if head(dir).is_none() {
        let boot = crate::keys::now();
        Log::open(dir, boot)?;
    }
    let _lock = locked(dir)?;
    let (file, last) = head(dir).ok_or("audit/head is unreadable")?;
    let line = json!({ "prev": hex(&last), "host": record }).to_string();
    let path = dir.join(&file);
    let mut out = OpenOptions::new()
        .append(true)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    put(dir, &path, &mut out, &line)?;
    out.sync_data()
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// One line of the log, where it is.
#[derive(Debug)]
struct Line {
    file: String,
    number: usize,
    raw: Vec<u8>,
    value: Option<Value>,
}

impl Line {
    fn at(&self) -> String {
        format!("{}:{}", self.file, self.number)
    }
    fn u64(&self, key: &str) -> Option<u64> {
        self.value.as_ref()?.get(key)?.as_u64()
    }
    fn is_start(&self) -> bool {
        self.value
            .as_ref()
            .is_some_and(|v| v.get("start").is_some())
    }
}

/// Every line of the log, oldest first.
fn lines(dir: &Path) -> Result<Vec<Line>, String> {
    let mut out = Vec::new();
    for path in files(dir) {
        let text = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let file = name(&path);
        for (k, raw) in text.split(|&b| b == b'\n').enumerate() {
            if raw.is_empty() {
                continue;
            }
            out.push(Line {
                file: file.clone(),
                number: k + 1,
                raw: raw.to_vec(),
                value: serde_json::from_slice(raw).ok(),
            });
        }
    }
    Ok(out)
}

/// What `rhizo audit verify` found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Records read.
    pub records: usize,
    /// Records the kernel dropped, its ring being full.
    pub dropped: u64,
    /// Every break in the chain, each naming where.
    pub problems: Vec<String>,
}

/// Walks the chain of the log in `dir`.
pub fn verify(dir: &Path) -> Result<Report, String> {
    // Held until the head is read; no lock file, no server ever wrote here.
    let lock = File::open(dir.join("lock")).ok();
    if let Some(lock) = &lock {
        lock.lock_shared()
            .map_err(|e| format!("cannot lock {}: {e}", dir.join("lock").display()))?;
    }
    let lines = lines(dir)?;
    let mut report = Report::default();
    let mut prev = ZERO;
    let mut boot: Option<u64> = None;
    let mut seq: Option<u64> = None;
    let mut before: Option<&Line> = None;
    for line in &lines {
        let Some(value) = &line.value else {
            report
                .problems
                .push(format!("{}: edited: not a record of the log", line.at()));
            prev = sha256(&line.raw);
            before = Some(line);
            continue;
        };
        let linked = value.get("prev").and_then(Value::as_str) == Some(hex(&prev).as_str());
        if line.is_start() {
            let start = &value["start"];
            let after = start["after"].as_str().unwrap_or_default();
            let expected = before.map(|b| b.file.as_str()).unwrap_or_default();
            if !linked || after != expected {
                report.problems.push(format!(
                    "{}: the log before this file was edited or removed (it follows `{after}`)",
                    line.at()
                ));
            }
            let this = start["boot"].as_u64();
            if this != boot {
                // The kernel numbers its records from 1.
                (boot, seq) = (this, Some(0));
            }
        } else if value.get("host").is_some() {
            // A record of the host's own: chained, outside the kernel's
            // sequence.
            report.records += 1;
            if !linked {
                report.problems.push(format!(
                    "{}: edited or removed: the line before it does not match its hash",
                    line.at()
                ));
            }
        } else {
            report.records += 1;
            let (s, dropped) = (
                line.u64("seq").unwrap_or(0),
                line.u64("dropped").unwrap_or(0),
            );
            report.dropped += dropped;
            let gap = seq.map(|p| (p, s.checked_sub(p + 1 + dropped)));
            if !linked {
                report.problems.push(match (before, gap) {
                    (Some(b), Some((_, Some(0)))) | (Some(b), None) => {
                        format!(
                            "{}: edited (the next line's hash does not match it)",
                            b.at()
                        )
                    }
                    _ => format!("{}: removed: records before this line", line.at()),
                });
            }
            match gap {
                Some((p, None)) => report
                    .problems
                    .push(format!("{}: reordered: seq {s} after seq {p}", line.at())),
                Some((p, Some(n))) if n > 0 => report.problems.push(format!(
                    "{}: missing: {n} records between seq {p} and {s} never reached the log",
                    line.at()
                )),
                _ => {}
            }
            seq = Some(s);
        }
        prev = sha256(&line.raw);
        before = Some(line);
    }
    match fs::read_to_string(dir.join("head")) {
        Ok(head) => {
            let expected = before
                .map(|b| format!("{} {}", b.file, hex(&prev)))
                .unwrap_or_default();
            if head.trim() != expected {
                report.problems.push(format!(
                    "the end of the log was removed or its last line edited (head: {})",
                    head.trim()
                ));
            }
        }
        Err(_) if lines.is_empty() => {}
        Err(_) => report.problems.push("audit/head is missing".into()),
    }
    Ok(report)
}

/// Which records `rhizo audit tail` shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub cell: Option<u32>,
    pub domain: Option<u32>,
    pub kind: Option<Kind>,
}

impl Filter {
    fn keeps(&self, v: &Value) -> bool {
        let is = |key: &str, want: Option<u32>| {
            want.is_none_or(|w| v.get(key).and_then(Value::as_u64) == Some(u64::from(w)))
        };
        is("cell", self.cell)
            && is("domain", self.domain)
            && self
                .kind
                .is_none_or(|k| v.get("kind").and_then(Value::as_str) == Some(k.as_str()))
    }
}

/// A record for people.
fn show(v: &Value) -> String {
    if let Some(host) = v.get("host") {
        let kind = host.get("kind").and_then(Value::as_str).unwrap_or("?");
        let line = format!("{:>6}  {:>13}  host {kind:<11}  {host}", "-", "");
        return crate::shown(line.as_bytes());
    }
    let n = |key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
    let mut out = format!(
        "{:>6}  {:>12.3}s  {:<16}  cell {:<4} domain {:<4}",
        n("seq"),
        n("ns") as f64 / 1e9,
        v.get("kind").and_then(Value::as_str).unwrap_or("?"),
        n("cell"),
        n("domain"),
    );
    if n("count") > 1 {
        out.push_str(&format!(" x{}", n("count")));
    }
    if n("dropped") > 0 {
        out.push_str(&format!(" ({} dropped before)", n("dropped")));
    }
    out.push_str("  ");
    let detail = v.get("detail").and_then(Value::as_str).unwrap_or("");
    out.push_str(&crate::shown(detail.as_bytes()));
    out
}

/// How much of each file of the log was read, in bytes.
pub type Place = HashMap<PathBuf, u64>;

/// The end of the log in `dir`: [`tail`] from there gives only what is
/// appended later.
pub fn end(dir: &Path) -> Place {
    let len = |path: &PathBuf| fs::metadata(path).map_or(0, |m| m.len());
    files(dir)
        .into_iter()
        .map(|p| (p.clone(), len(&p)))
        .collect()
}

/// The records of the log in `dir` that `filter` keeps, for people, after
/// what was `read`; and what is read then. A line still being written is
/// left for the next time. A file that went, or is shorter than what was
/// read of it, is another log's: it is read from its start.
pub fn tail(dir: &Path, filter: &Filter, read: Place) -> Result<(Vec<String>, Place), String> {
    let (found, read) = records(dir, filter, read)?;
    Ok((found.iter().map(show).collect(), read))
}

/// What the kernel recorded of the end of `cell` after what was `read`, to
/// print; waits up to `wait` for it, as the end itself may come first.
pub fn end_of(dir: &Path, cell: u32, mut read: Place, wait: Duration) -> Option<String> {
    let filter = Filter {
        cell: Some(cell),
        domain: None,
        kind: Some(Kind::Ended),
    };
    let until = Instant::now() + wait;
    loop {
        let (found, now) = records(dir, &filter, read).ok()?;
        if let Some(detail) = found.first().and_then(|v| v.get("detail")?.as_str()) {
            return Some(crate::shown(detail.as_bytes()));
        }
        if Instant::now() >= until {
            return None;
        }
        read = now;
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The records [`tail`] shows, as they are.
pub fn records(
    dir: &Path,
    filter: &Filter,
    mut read: Place,
) -> Result<(Vec<Value>, Place), String> {
    let mut found = Vec::new();
    let files = files(dir);
    read.retain(|path, _| files.contains(path));
    for path in files {
        let at = |e: std::io::Error| format!("cannot read {}: {e}", path.display());
        let len = fs::metadata(&path).map_err(at)?.len();
        let from = read.entry(path.clone()).or_default();
        if len == *from {
            continue;
        }
        if len < *from {
            *from = 0;
        }
        let mut text = Vec::new();
        let mut file = File::open(&path).map_err(at)?;
        file.seek(SeekFrom::Start(*from)).map_err(at)?;
        file.read_to_end(&mut text).map_err(at)?;
        text.truncate(text.iter().rposition(|&b| b == b'\n').map_or(0, |n| n + 1));
        *from += text.len() as u64;
        found.extend(
            text.split(|&b| b == b'\n')
                .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
                .filter(|v| v.get("start").is_none() && filter.keeps(v)),
        );
    }
    Ok((found, read))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rhizo-audit-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn record(seq: u64, kind: Kind, cell: u32, dropped: u64) -> Record {
        Record {
            seq,
            ns: seq * 1000,
            kind,
            cell,
            domain: 1,
            count: 1,
            dropped,
            detail: format!("record {seq}").into_bytes(),
        }
    }

    /// A log of a grant-like policy change, a move and an egress denial,
    /// then a restart of `rhizo` (a new boot) and two more.
    fn written(dir: &Path) {
        let mut log = Log::open(dir, 100).unwrap();
        log.append(&record(1, Kind::Policy, 3, 0)).unwrap();
        log.append(&record(2, Kind::Moved, 4, 0)).unwrap();
        log.append(&record(3, Kind::Egress, 4, 0)).unwrap();
        log.sync();
        drop(log);
        let mut log = Log::open(dir, 200).unwrap();
        log.append(&record(1, Kind::Scope, 5, 0)).unwrap();
        log.append(&record(2, Kind::Created, 6, 0)).unwrap();
    }

    /// A line the log could not take whole, with the head that names it,
    /// leaves nothing: the next one follows the last that was taken.
    #[test]
    fn a_line_that_does_not_fit_leaves_nothing() {
        let dir = temp("full");
        let mut log = Log::open(&dir, 100).unwrap();
        log.append(&record(1, Kind::Policy, 3, 0)).unwrap();
        // The next head cannot be written, or cannot take its place.
        let (new, head) = (dir.join("head.new"), dir.join("head"));
        fs::create_dir(&new).unwrap();
        assert!(log.append(&record(2, Kind::Moved, 4, 0)).is_err());
        assert!(append_host(&dir, &json!({ "kind": "saved" })).is_err());
        fs::remove_dir(&new).unwrap();
        let kept = fs::read(&head).unwrap();
        fs::remove_file(&head).unwrap();
        fs::create_dir_all(head.join("in the way")).unwrap();
        assert!(log.append(&record(2, Kind::Moved, 4, 0)).is_err());
        fs::remove_dir_all(&head).unwrap();
        fs::write(&head, kept).unwrap();
        log.append(&record(2, Kind::Moved, 4, 0)).unwrap();
        append_host(&dir, &json!({ "kind": "saved" })).unwrap();
        log.append(&record(3, Kind::Ended, 4, 0)).unwrap();
        let found = verify(&dir).unwrap();
        assert_eq!((found.records, found.problems), (4, Vec::new()));
        let _ = fs::remove_dir_all(&dir);
    }

    fn edit(path: &Path, line: usize, f: impl FnOnce(&mut String)) {
        let text = fs::read_to_string(path).unwrap();
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        f(&mut lines[line - 1]);
        fs::write(path, lines.join("\n") + "\n").unwrap();
    }

    proptest::proptest! {
        #[test]
        fn sha256_fed_in_pieces_is_the_same(
            data in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..300),
            cuts in proptest::collection::vec(0usize..300, 0..6),
        ) {
            let mut hasher = Sha256::default();
            let mut from = 0;
            let mut cuts: Vec<usize> = cuts.into_iter().map(|c| c.min(data.len())).collect();
            cuts.sort_unstable();
            for cut in cuts {
                hasher.update(&data[from..cut]);
                from = cut;
            }
            hasher.update(&data[from..]);
            proptest::prop_assert_eq!(hasher.finish(), sha256(&data));
        }
    }

    /// A host record appended by another process between the server's
    /// own keeps the chain whole, and a host record starts a log too.
    #[test]
    fn host_records_join_the_chain() {
        let dir = temp("host");
        append_host(&dir, &json!({ "kind": "proxy-build", "build": "first" })).unwrap();
        let mut log = Log::open(&dir, 100).unwrap();
        log.append(&record(1, Kind::Policy, 3, 0)).unwrap();
        append_host(&dir, &json!({ "kind": "proxy-build", "build": "b" })).unwrap();
        log.append(&record(2, Kind::Moved, 4, 0)).unwrap();
        append_host(&dir, &json!({ "kind": "proxy-build", "build": "c" })).unwrap();
        let report = verify(&dir).unwrap();
        assert_eq!((report.records, report.problems), (5, Vec::<String>::new()));
        let (shown, _) = tail(&dir, &Filter::default(), Place::default()).unwrap();
        assert!(shown[2].contains("host proxy-build") && shown[2].contains("\"b\""));
        let _ = fs::remove_dir_all(dir);
    }

    /// Records that did not reach the log are missing at the start of a boot
    /// as anywhere else.
    #[test]
    fn records_missing_at_the_start_of_a_boot_are_found() {
        let dir = temp("early");
        let mut log = Log::open(&dir, 100).unwrap();
        log.append(&record(3, Kind::Policy, 3, 0)).unwrap();
        let problems = verify(&dir).unwrap().problems;
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("missing: 2 records"), "{problems:?}");
        let _ = fs::remove_dir_all(dir);
    }

    /// Runs `write` while another process holds the log's lock, which
    /// appends a host record before it lets go.
    fn overtaken(dir: &Path, write: impl FnOnce() + Send) {
        let lock = OpenOptions::new()
            .write(true)
            .open(dir.join("lock"))
            .unwrap();
        lock.lock().unwrap();
        std::thread::scope(|s| {
            s.spawn(write);
            std::thread::sleep(Duration::from_millis(300));
            // As `append_host` writes it, under the lock held here.
            let (file, last) = head(dir).unwrap();
            let line = json!({ "prev": hex(&last), "host": { "kind": "between" } }).to_string();
            let mut out = OpenOptions::new()
                .append(true)
                .open(dir.join(&file))
                .unwrap();
            out.write_all(format!("{line}\n").as_bytes()).unwrap();
            let last = hex(&sha256(line.as_bytes()));
            fs::write(dir.join("head"), format!("{file} {last}\n")).unwrap();
            lock.unlock().unwrap();
        });
    }

    /// A host record that goes in while a server starts the log's next
    /// file is the one that file follows.
    #[test]
    fn a_restart_follows_the_last_record() {
        let dir = temp("restart");
        written(&dir);
        overtaken(&dir, || drop(Log::open(&dir, 300).unwrap()));
        assert_eq!(verify(&dir).unwrap().problems, Vec::<String>::new());
        let _ = fs::remove_dir_all(dir);
    }

    /// The same when the next file starts because the last one is full.
    #[test]
    fn a_full_file_is_followed_from_its_last_record() {
        let dir = temp("full");
        let mut log = Log::open(&dir, 100).unwrap();
        log.append(&record(1, Kind::Policy, 3, 0)).unwrap();
        log.size = FILE_MAX; // as if it were full
        overtaken(&dir, || log.append(&record(2, Kind::Moved, 4, 0)).unwrap());
        assert_eq!(verify(&dir).unwrap().problems, Vec::<String>::new());
        let _ = fs::remove_dir_all(dir);
    }

    /// After the server connected to the kernel again the log says so, and
    /// between which two records some are missing, if they are (spec
    /// `control-plane`, "The server connects again").
    #[test]
    fn records_lost_with_a_connection_are_said() {
        let dir = temp("reconnected");
        let mut log = Log::open(&dir, 100).unwrap();
        log.append(&record(1, Kind::Policy, 3, 0)).unwrap();
        log.reconnected().unwrap();
        log.append(&record(2, Kind::Policy, 3, 0)).unwrap();
        log.reconnected().unwrap();
        // The kernel counts 2 of the 5 missing as dropped itself.
        log.append(&record(8, Kind::Moved, 4, 2)).unwrap();
        let said: Vec<Value> = lines(&dir)
            .unwrap()
            .into_iter()
            .filter_map(|l| l.value?.get("host").cloned())
            .collect();
        assert_eq!(
            said,
            [
                json!({ "kind": "reconnected", "after": 1 }),
                json!({ "kind": "reconnected", "after": 2 }),
                json!({ "kind": "records-lost", "after": 2, "before": 8, "count": 3 }),
            ]
        );
        let problems = verify(&dir).unwrap().problems;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("missing: 3 records between seq 2 and 8"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn sha256_matches_fips_180_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            hex(&sha256(&[b'a'; 1_000_000])),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn audit_log_verifies_and_survives_a_restart() {
        let dir = temp("restart");
        written(&dir);
        let report = verify(&dir).unwrap();
        assert_eq!(report.problems, Vec::<String>::new());
        assert_eq!((report.records, report.dropped), (5, 0));
        // The second boot's file is chained to the first's last line.
        let second = fs::read_to_string(dir.join("audit-000001.jsonl")).unwrap();
        let first = fs::read_to_string(dir.join("audit-000000.jsonl")).unwrap();
        let start: Value = serde_json::from_str(second.lines().next().unwrap()).unwrap();
        assert_eq!(
            start["prev"],
            hex(&sha256(first.lines().last().unwrap().as_bytes()))
        );
        assert_eq!(start["start"]["after"], "audit-000000.jsonl");
        let (shown, _) = tail(&dir, &Filter::default(), Place::default()).unwrap();
        assert_eq!(shown.len(), 5);
        assert!(shown[2].contains("egress-denied") && shown[2].contains("record 3"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn audit_tail_filters() {
        let dir = temp("tail");
        written(&dir);
        let only = |filter: Filter| tail(&dir, &filter, Place::default()).unwrap().0;
        assert_eq!(
            only(Filter {
                cell: Some(4),
                ..Filter::default()
            })
            .len(),
            2
        );
        let scope = only(Filter {
            kind: Some(Kind::Scope),
            ..Filter::default()
        });
        assert_eq!(scope.len(), 1);
        assert!(scope[0].contains("scope-denied") && scope[0].contains("cell 5"));
        assert_eq!(
            only(Filter {
                domain: Some(9),
                ..Filter::default()
            })
            .len(),
            0
        );
        // From there on: what `--follow` prints next.
        let (_, n) = tail(&dir, &Filter::default(), Place::default()).unwrap();
        assert_eq!(tail(&dir, &Filter::default(), n).unwrap().0.len(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The end of a cell started after `read`: its own, not that of an
    /// earlier cell of that number, also when the record comes later; as text
    /// a terminal only prints.
    #[test]
    fn the_end_of_a_cell_is_found() {
        let dir = temp("ends");
        let mut log = Log::open(&dir, 1).unwrap();
        let ended = |seq, cell, detail: &[u8]| Record {
            detail: detail.to_vec(),
            ..record(seq, Kind::Ended, cell, 0)
        };
        log.append(&ended(1, 4, b"Exited(0)")).unwrap();
        let from = end(&dir);
        let none = |cell| end_of(&dir, cell, from.clone(), Duration::ZERO);
        assert_eq!(none(4), None);
        log.append(&ended(2, 5, b"Fault")).unwrap();
        assert_eq!(none(4), None);
        std::thread::scope(|s| {
            let found = s.spawn(|| end_of(&dir, 4, from.clone(), Duration::from_secs(60)));
            log.append(&ended(3, 4, b"Fault: \x1b[2J")).unwrap();
            assert_eq!(found.join().unwrap().unwrap(), r"Fault: \u{1b}[2J");
        });
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `--follow` may read while a record is being written: it prints it once,
    /// whole, when it is.
    #[test]
    fn audit_tail_waits_for_the_end_of_a_record() {
        let dir = temp("half");
        written(&dir);
        let all = |from| tail(&dir, &Filter::default(), from).unwrap();
        let (shown, read) = all(Place::default());
        let last = shown.last().unwrap();
        let path = dir.join("audit-000001.jsonl");
        let line = fs::read_to_string(&path).unwrap();
        let line = line.lines().last().unwrap();
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&line.as_bytes()[..20]).unwrap();
        let (half, read) = all(read);
        assert_eq!(half.len(), 0);
        file.write_all(&line.as_bytes()[20..]).unwrap();
        file.write_all(b"\n").unwrap();
        let (whole, read) = all(read);
        assert_eq!(whole, std::slice::from_ref(last));
        assert_eq!(all(read).0.len(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A log removed and begun again, or cut short, is read from its start.
    #[test]
    fn audit_tail_reads_a_new_log_of_the_same_name() {
        let dir = temp("again");
        written(&dir);
        let all = |from| tail(&dir, &Filter::default(), from).unwrap();
        let (_, read) = all(Place::default());
        fs::remove_dir_all(&dir).unwrap();
        let mut log = Log::open(&dir, 300).unwrap();
        log.append(&record(7, Kind::Policy, 3, 0)).unwrap();
        let (shown, read) = all(read);
        assert_eq!(shown.len(), 1);
        assert!(shown[0].contains("record 7"));
        // Gone while it was looked for, back with as many bytes.
        fs::remove_dir_all(&dir).unwrap();
        let (_, read) = all(read);
        let mut log = Log::open(&dir, 300).unwrap();
        log.append(&record(8, Kind::Policy, 3, 0)).unwrap();
        assert!(all(read).0[0].contains("record 8"));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// What a cell put in a record is written out, not done.
    #[test]
    fn audit_tail_shows_escapes_as_text() {
        let dir = temp("escapes");
        let mut log = Log::open(&dir, 100).unwrap();
        let mut hidden = record(1, Kind::Policy, 3, 0);
        hidden.detail = b"\x1b[2Kgone".to_vec();
        log.append(&hidden).unwrap();
        let (shown, _) = tail(&dir, &Filter::default(), Place::default()).unwrap();
        assert!(shown[0].ends_with(r"\u{1b}[2Kgone"), "{shown:?}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_edited_audit_record_is_named() {
        let dir = temp("edited");
        written(&dir);
        edit(&dir.join("audit-000000.jsonl"), 3, |l| {
            *l = l.replace("\"cell\":4", "\"cell\":9");
        });
        let report = verify(&dir).unwrap();
        assert_eq!(
            report.problems,
            ["audit-000000.jsonl:3: edited (the next line's hash does not match it)"]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_removed_audit_record_is_found() {
        let dir = temp("removed");
        written(&dir);
        let path = dir.join("audit-000000.jsonl");
        let text = fs::read_to_string(&path).unwrap();
        let kept: Vec<&str> = text
            .lines()
            .enumerate()
            .filter(|(k, _)| *k != 2)
            .map(|(_, l)| l)
            .collect();
        fs::write(&path, kept.join("\n") + "\n").unwrap();
        let report = verify(&dir).unwrap();
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.starts_with("audit-000000.jsonl:3: removed")),
            "{:?}",
            report.problems
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_removed_audit_file_and_a_cut_end_are_found() {
        let dir = temp("file");
        written(&dir);
        let mut log = Log::open(&dir, 300).unwrap();
        log.append(&record(1, Kind::Limits, 7, 0)).unwrap();
        drop(log);
        fs::remove_file(dir.join("audit-000001.jsonl")).unwrap();
        let report = verify(&dir).unwrap();
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.starts_with("audit-000002.jsonl:1: the log before")),
            "{:?}",
            report.problems
        );
        fs::remove_dir_all(&dir).unwrap();
        // The last line removed.
        let dir = temp("cut");
        written(&dir);
        let path = dir.join("audit-000001.jsonl");
        let text = fs::read_to_string(&path).unwrap();
        let kept: Vec<&str> = text.lines().take(2).collect();
        fs::write(&path, kept.join("\n") + "\n").unwrap();
        let report = verify(&dir).unwrap();
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.starts_with("the end of the log")),
            "{:?}",
            report.problems
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Records lost between the kernel and the host show as a gap; records
    /// the kernel dropped show as its count, and are no gap.
    #[test]
    fn missing_and_dropped_audit_records_are_told_apart() {
        let dir = temp("missing");
        let mut log = Log::open(&dir, 100).unwrap();
        log.append(&record(1, Kind::Created, 1, 0)).unwrap();
        log.append(&record(5, Kind::Created, 1, 3)).unwrap(); // 3 dropped
        log.append(&record(9, Kind::Created, 1, 0)).unwrap(); // 3 missing
        log.append(&record(8, Kind::Created, 1, 0)).unwrap();
        drop(log);
        let report = verify(&dir).unwrap();
        assert_eq!(report.dropped, 3);
        assert_eq!(
            report.problems,
            [
                "audit-000000.jsonl:4: missing: 3 records between seq 5 and 9 never reached the log",
                "audit-000000.jsonl:5: reordered: seq 8 after seq 9",
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `rhizo audit verify` while the background server appends: what it
    /// reads is a whole log, never one whose end it took for cut.
    #[test]
    fn audit_verify_holds_while_the_log_grows() {
        let dir = temp("live");
        let mut log = Log::open(&dir, 100).unwrap();
        log.append(&record(1, Kind::Created, 1, 0)).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = std::thread::spawn({
            let stop = stop.clone();
            move || {
                let mut seq = 2;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    log.append(&record(seq, Kind::Created, 1, 0)).unwrap();
                    if seq % 64 == 0 {
                        log.size = FILE_MAX; // and a new file now and then
                    }
                    seq += 1;
                }
            }
        });
        for _ in 0..200 {
            assert_eq!(verify(&dir).unwrap().problems, Vec::<String>::new());
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        writer.join().unwrap();
        assert_eq!(verify(&dir).unwrap().problems, Vec::<String>::new());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_full_audit_file_continues_in_the_next() {
        let dir = temp("rotate");
        let mut log = Log::open(&dir, 100).unwrap();
        log.append(&record(1, Kind::Created, 1, 0)).unwrap();
        log.size = FILE_MAX; // as if it were full
        log.append(&record(2, Kind::Created, 1, 0)).unwrap();
        drop(log);
        assert_eq!(files(&dir).len(), 2);
        assert_eq!(verify(&dir).unwrap().problems, Vec::<String>::new());
        fs::remove_dir_all(&dir).unwrap();
    }

    fn reference(data: &[u8]) -> [u8; 32] {
        use sha2::Digest;
        sha2::Sha256::digest(data).into()
    }

    /// The lengths where padding goes wrong: one block or two, the length
    /// fitting after the 0x80 byte or not.
    #[test]
    fn sha256_matches_rustcrypto_at_padding_boundaries() {
        for len in [0, 1, 55, 56, 57, 63, 64, 65, 119, 120, 127, 128, 129, 1000] {
            let data: Vec<u8> = (0..len).map(|k| (k * 31 + 7) as u8).collect();
            assert_eq!(sha256(&data), reference(&data), "{len} bytes");
        }
    }

    proptest! {
        #[test]
        fn sha256_matches_rustcrypto(data in proptest::collection::vec(any::<u8>(), 0..=1000)) {
            prop_assert_eq!(sha256(&data), reference(&data));
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Any change of any byte of the log, or a line removed or two
        /// swapped, is reported.
        #[test]
        fn any_audit_edit_is_detected(
            at in any::<prop::sample::Index>(),
            byte in any::<u8>(),
            how in 0u8..3,
        ) {
            let dir = temp("prop");
            written(&dir);
            let path = files(&dir)[at.index(2)].clone();
            let text = fs::read(&path).unwrap();
            let mut lines: Vec<Vec<u8>> =
                text.split(|&b| b == b'\n').filter(|l| !l.is_empty()).map(<[u8]>::to_vec).collect();
            let k = at.index(lines.len());
            match how {
                0 => {
                    let line = &mut lines[k];
                    let i = at.index(line.len());
                    prop_assume!(line[i] != byte && byte != b'\n');
                    line[i] = byte;
                }
                1 => {
                    lines.remove(k);
                }
                _ => {
                    let j = (k + 1) % lines.len();
                    lines.swap(k, j);
                }
            }
            let mut out = lines.join(&b'\n');
            out.push(b'\n');
            fs::write(&path, out).unwrap();
            let report = verify(&dir).unwrap();
            fs::remove_dir_all(&dir).unwrap();
            prop_assert!(!report.problems.is_empty());
        }
    }
}
