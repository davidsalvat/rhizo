//! Module files and their signatures (design D4 of `add-cell-modules`,
//! task 2.1): what `rhizo module load` checks before it sends a module to
//! the kernel. The kernel trusts this verification and never sees a key.
//!
//! A module file is its contents followed by its manifest and the manifest's
//! length:
//!
//! ```text
//! contents || manifest (canonical TOML) || manifest length u32 LE
//! ```
//!
//! The contents are a snapshot file (`snapshots-on-disk`) or, if the
//! manifest says `contents = "wheels"` (change `warm-up-at-load`), the
//! lockfile and one wheel for each of its pins, in the order of the
//! projects' normalized names, each behind its length (u64 LE).
//!
//! The manifest is TOML in one canonical form, so that the same manifest
//! always has the same bytes and digest: top-level keys, then tables, each
//! sorted by name, every value a string or an unsigned integer, no
//! comment, one blank line before each table. Anything else is refused.
//!
//! The signature, `FILE.minisig`, is minisign's: Ed25519 over the
//! BLAKE2b-512 of the whole file (algorithm `ED`), its trusted comment
//! starting with the module's `name@version`, then `base:<digest>` when the
//! manifest names a base, and holding the signing time as
//! `timestamp:<seconds since 1970>`. Operators can sign and check modules
//! with the `minisign` tool itself.
//!
//! The trust directory (`$RHIZO_TRUST`, else `~/.rhizo/trust`) holds the
//! trusted public keys, `keys/<key-id>.pub` in minisign's format, each with
//! its sidecar `keys/<key-id>.toml` (task 2.1a, design D4a): `purpose`
//! (`modules` or `revocation`), `owner`, `not_before` and, when it ends,
//! `not_after`, in seconds since 1970. A signature counts only if its
//! signing time is within its key's validity and the validity has not
//! ended. The revocation list, `revoked.toml`, holds its `sequence` and a
//! table `[key.<key-id>]` for each revoked key and `[digest.<digest>]` for
//! each revoked file; `revoked.toml.minisig` is its signature by a key
//! whose purpose is `revocation`, its trusted comment `revoked.toml` then
//! the signing time. Key identifiers are minisign's key numbers as 16
//! hexadecimal digits, digests the BLAKE2b-512 of a file as 128. `rhizo`
//! refuses a trust directory, or a file in it, that its group or others
//! can write or that another user than root owns, as ssh does.

use blake2::{Blake2b512, Digest};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A manifest value: a string or an unsigned integer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Int(u64),
}

/// Keys and their values, in name order.
pub type Table = BTreeMap<String, Value>;

/// A TOML document of the canonical form: top-level keys and tables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Toml {
    pub top: Table,
    pub tables: BTreeMap<String, Table>,
}

/// Whether `name` is a key: `[a-z0-9_]`, not empty.
fn is_key(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether `name` is a table name: keys joined by dots.
fn is_table(name: &str) -> bool {
    name.split('.').all(is_key)
}

fn encode_table(out: &mut String, t: &Table) {
    for (k, v) in t {
        out.push_str(k);
        out.push_str(" = ");
        match v {
            Value::Int(n) => out.push_str(&n.to_string()),
            Value::Str(s) => {
                out.push('"');
                for c in s.chars() {
                    match c {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\t' => out.push_str("\\t"),
                        c => out.push(c),
                    }
                }
                out.push('"');
            }
        }
        out.push('\n');
    }
}

/// One value as the canonical form writes it.
fn decode_value(text: &str) -> Option<Value> {
    let Some(inner) = text.strip_prefix('"') else {
        let n: u64 = text.parse().ok()?;
        return (n.to_string() == text).then_some(Value::Int(n));
    };
    let inner = inner.strip_suffix('"')?;
    let mut s = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => s.push(match chars.next()? {
                '"' => '"',
                '\\' => '\\',
                'n' => '\n',
                't' => '\t',
                _ => return None,
            }),
            '"' => return None,
            c if c.is_control() => return None,
            c => s.push(c),
        }
    }
    Some(Value::Str(s))
}

impl Toml {
    /// The canonical text.
    pub fn encode(&self) -> String {
        let mut out = String::new();
        encode_table(&mut out, &self.top);
        for (name, t) in &self.tables {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push('[');
            out.push_str(name);
            out.push_str("]\n");
            encode_table(&mut out, t);
        }
        out
    }

    /// The document `text` holds, which must be in the canonical form.
    pub fn decode(text: &str) -> Result<Toml, String> {
        let mut doc = Toml::default();
        let mut table: Option<String> = None;
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                if !is_table(name) || doc.tables.contains_key(name) {
                    return Err(format!("bad table `{name}`"));
                }
                doc.tables.insert(name.to_string(), Table::new());
                table = Some(name.to_string());
                continue;
            }
            let (k, v) = line
                .split_once(" = ")
                .ok_or_else(|| format!("not a key and value: `{line}`"))?;
            let v = decode_value(v).ok_or_else(|| format!("bad value in `{line}`"))?;
            let t = match &table {
                Some(name) => doc.tables.get_mut(name).expect("inserted"),
                None => &mut doc.top,
            };
            if !is_key(k) || t.insert(k.to_string(), v).is_some() {
                return Err(format!("bad key `{k}`"));
            }
        }
        if doc.encode() != text {
            return Err("not in the canonical form (keys sorted, no comment)".into());
        }
        Ok(doc)
    }

    /// The string at `key` of the top level.
    pub fn str(&self, key: &str) -> Option<&str> {
        match self.top.get(key) {
            Some(Value::Str(s)) => Some(s),
            _ => None,
        }
    }
}

/// A module's manifest (design D4): `name`, `version` and `arch`, the
/// `base` table (`name`, `version`, `digest`) of a module built on
/// another, and the rest (`contents`, `interface`, `entry`, `egress_request`,
/// `min_limits`, `files_for`, `lockfile_digest`, `tree_digest`,
/// `builder`), kept as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub doc: Toml,
}

impl Manifest {
    /// The manifest of `doc`, refused without a `name`, `version` or
    /// `arch`, or with a `base` table lacking its `digest`.
    pub fn new(doc: Toml) -> Result<Manifest, String> {
        for key in ["name", "version", "arch"] {
            if doc.str(key).is_none_or(str::is_empty) {
                return Err(format!("the manifest has no `{key}`"));
            }
        }
        if let Some(base) = doc.tables.get("base")
            && !matches!(base.get("digest"), Some(Value::Str(d)) if is_digest(d))
        {
            return Err("the manifest's `base` has no digest".into());
        }
        Ok(Manifest { doc })
    }

    pub fn name(&self) -> &str {
        self.doc.str("name").unwrap_or_default()
    }

    pub fn version(&self) -> &str {
        self.doc.str("version").unwrap_or_default()
    }

    /// The digest of the base module's file, if it has one.
    pub fn base_digest(&self) -> Option<&str> {
        match self.doc.tables.get("base")?.get("digest")? {
            Value::Str(d) => Some(d),
            Value::Int(_) => None,
        }
    }
}

/// Whether `d` is a BLAKE2b-512 digest as written: 128 lowercase
/// hexadecimal digits.
pub fn is_digest(d: &str) -> bool {
    d.len() == 128
        && d.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The BLAKE2b-512 of `bytes`, as written.
pub fn digest(bytes: &[u8]) -> String {
    hex(&Blake2b512::digest(bytes))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What a module file holds.
#[derive(Debug)]
pub enum Contents<'a> {
    /// A frozen cell: the kernel checks it as untrusted bytes.
    Snapshot(&'a [u8]),
    /// What to make one of: a lockfile, and the wheel of each of its pins.
    Wheels {
        lock: &'a [u8],
        wheels: Vec<&'a [u8]>,
    },
}

/// The SHA-256 of `bytes`, as lockfiles write it.
pub fn sha256(bytes: &[u8]) -> String {
    hex(&sha2::Sha256::digest(bytes))
}

impl<'a> Contents<'a> {
    /// The lockfile and wheels of `bytes`, each wheel one its pin allows and
    /// nothing left over.
    fn wheels(mut bytes: &'a [u8]) -> Result<Contents<'a>, String> {
        let mut part = || {
            let (len, rest) = bytes.split_first_chunk().ok_or("a part is missing")?;
            let len = usize::try_from(u64::from_le_bytes(*len)).ok();
            let (part, rest) = len
                .and_then(|len| rest.split_at_checked(len))
                .ok_or("a part is longer than the file")?;
            bytes = rest;
            Ok::<_, String>(part)
        };
        let lock = part().map_err(|e| format!("its lockfile: {e}"))?;
        let pins = std::str::from_utf8(lock)
            .map_err(|_| "it is not UTF-8".to_string())
            .and_then(crate::proxy::Lock::parse)
            .map_err(|e| format!("its lockfile: {e}"))?;
        let mut wheels = Vec::new();
        for (name, pin) in &pins.pins {
            let wheel = part().map_err(|e| format!("the wheel of `{name}`: {e}"))?;
            let sha = sha256(wheel);
            if !pin.hashes.contains(&sha) {
                return Err(format!(
                    "the wheel of `{name}` is none its lockfile pins: its SHA-256 is {sha}"
                ));
            }
            wheels.push(wheel);
        }
        if !bytes.is_empty() {
            return Err(format!("{} bytes after its last wheel", bytes.len()));
        }
        Ok(Contents::Wheels { lock, wheels })
    }
}

/// A module file split: its contents and its manifest.
#[derive(Debug)]
pub struct ModuleFile<'a> {
    pub contents: Contents<'a>,
    pub manifest: Manifest,
}

impl<'a> ModuleFile<'a> {
    /// Splits `bytes`, and checks wheels against their lockfile, and it
    /// against the manifest. A snapshot is not looked at.
    pub fn parse(bytes: &'a [u8]) -> Result<ModuleFile<'a>, String> {
        let short = || "too short for a module file".to_string();
        let at = bytes.len().checked_sub(4).ok_or_else(short)?;
        let len = u32::from_le_bytes(bytes[at..].try_into().expect("four bytes")) as usize;
        let start = at.checked_sub(len).ok_or_else(short)?;
        let text = std::str::from_utf8(&bytes[start..at])
            .map_err(|_| "the manifest is not UTF-8".to_string())?;
        let manifest = Manifest::new(Toml::decode(text).map_err(|e| format!("manifest: {e}"))?)?;
        let contents = match manifest.doc.top.get("contents") {
            None => Contents::Snapshot(&bytes[..start]),
            Some(Value::Str(s)) if s == "wheels" => Contents::wheels(&bytes[..start])?,
            Some(_) => return Err("the manifest names contents this `rhizo` does not know".into()),
        };
        if let Contents::Wheels { lock, .. } = contents
            && manifest.doc.str("lockfile_digest") != Some(digest(lock).as_str())
        {
            return Err("its lockfile is not the one its manifest names".into());
        }
        Ok(ModuleFile { contents, manifest })
    }

    /// The file of `contents` with `manifest`, which names their kind.
    pub fn build(contents: &Contents, manifest: &Manifest) -> Vec<u8> {
        let mut out = Vec::new();
        match contents {
            Contents::Snapshot(bytes) => out.extend_from_slice(bytes),
            Contents::Wheels { lock, wheels } => {
                for part in std::iter::once(lock).chain(wheels) {
                    out.extend_from_slice(&(part.len() as u64).to_le_bytes());
                    out.extend_from_slice(part);
                }
            }
        }
        let text = manifest.doc.encode();
        out.extend_from_slice(text.as_bytes());
        out.extend_from_slice(&(text.len() as u32).to_le_bytes());
        out
    }
}

/// Standard base64 with padding, as minisign writes it: the bytes, or
/// `None` for anything else.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let b = text.as_bytes();
    if b.is_empty() || !b.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (i, quad) in b.chunks(4).enumerate() {
        let last = i == b.len() / 4 - 1;
        let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut n = 0u32;
        for &c in &quad[..4 - pad] {
            n = (n << 6) | value(c)?;
        }
        n <<= 6 * pad as u32;
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[1..4 - pad]);
    }
    Some(out)
}

/// `bytes` in standard base64 with padding, as minisign writes it.
pub fn base64_encode(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let mut n = [0u8; 3];
        n[..chunk.len()].copy_from_slice(chunk);
        let v = u32::from_be_bytes([0, n[0], n[1], n[2]]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[(v >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A minisign key number as written: 16 hexadecimal digits of the
/// little-endian number, as minisign prints it.
fn key_id(keynum: &[u8]) -> String {
    format!(
        "{:016x}",
        u64::from_le_bytes(keynum.try_into().expect("eight bytes"))
    )
}

/// The key number of identifier `id` (16 hexadecimal digits).
pub fn keynum(id: &str) -> Option<[u8; 8]> {
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    (id.len() == 16 && id.bytes().all(hex))
        .then(|| u64::from_str_radix(id, 16).ok())
        .flatten()
        .map(u64::to_le_bytes)
}

/// The base64 line after the comment line of minisign `text`, and the
/// lines after it.
fn after_comment<'t>(text: &'t str, what: &str) -> Result<std::str::Lines<'t>, String> {
    let mut lines = text.lines();
    match lines.next() {
        Some(l) if l.starts_with("untrusted comment: ") => Ok(lines),
        _ => Err(format!("not a minisign {what}")),
    }
}

/// A trusted public key: its identifier and Ed25519 key.
#[derive(Debug, Clone)]
pub struct PublicKey {
    pub id: String,
    key: ed25519_dalek::VerifyingKey,
}

impl PublicKey {
    /// The key of a minisign public key file's `text`.
    pub fn parse(text: &str) -> Result<PublicKey, String> {
        let bad = || "not a minisign public key".to_string();
        let mut lines = after_comment(text, "public key")?;
        let raw = lines.next().and_then(base64_decode).ok_or_else(bad)?;
        if raw.len() != 42 || &raw[..2] != b"Ed" {
            return Err(bad());
        }
        let key = ed25519_dalek::VerifyingKey::from_bytes(&raw[10..].try_into().expect("32"))
            .map_err(|_| bad())?;
        Ok(PublicKey {
            id: key_id(&raw[2..10]),
            key,
        })
    }

    /// The key of key number `keynum`.
    pub fn new(keynum: [u8; 8], key: ed25519_dalek::VerifyingKey) -> PublicKey {
        PublicKey {
            id: key_id(&keynum),
            key,
        }
    }

    /// The text of its minisign public key file.
    pub fn encode(&self) -> String {
        let mut raw = b"Ed".to_vec();
        raw.extend_from_slice(&keynum(&self.id).expect("an identifier"));
        raw.extend_from_slice(self.key.as_bytes());
        format!(
            "untrusted comment: minisign public key {}\n{}\n",
            self.id.to_uppercase(),
            base64_encode(&raw)
        )
    }
}

/// A minisign signature: its key's identifier, the signature of the
/// file's BLAKE2b-512, the trusted comment and the signature over both.
#[derive(Debug)]
pub struct Signature {
    pub key: String,
    sig: [u8; 64],
    pub trusted: String,
    global: [u8; 64],
}

impl Signature {
    /// The signature of a `.minisig` file's `text`: only the prehashed
    /// algorithm (`ED`), which signs the BLAKE2b-512 of the file.
    pub fn parse(text: &str) -> Result<Signature, String> {
        let bad = || "not a minisign signature".to_string();
        let mut lines = after_comment(text, "signature")?;
        let raw = lines.next().and_then(base64_decode).ok_or_else(bad)?;
        if raw.len() != 74 {
            return Err(bad());
        }
        if &raw[..2] != b"ED" {
            return Err(
                "a signature of the whole file, not of its BLAKE2b-512 (minisign -H)".into(),
            );
        }
        let trusted = lines
            .next()
            .and_then(|l| l.strip_prefix("trusted comment: "))
            .ok_or_else(bad)?;
        let global = lines.next().and_then(base64_decode).ok_or_else(bad)?;
        Ok(Signature {
            key: key_id(&raw[2..10]),
            sig: raw[10..].try_into().expect("64"),
            trusted: trusted.to_string(),
            global: global.try_into().map_err(|_| bad())?,
        })
    }

    /// The signature by key `key` of a file's BLAKE2b-512 (`sig`) and of
    /// `sig` followed by `trusted` (`global`).
    pub fn new(key: &str, sig: [u8; 64], trusted: &str, global: [u8; 64]) -> Signature {
        Signature {
            key: key.into(),
            sig,
            trusted: trusted.into(),
            global,
        }
    }

    /// The text of its `.minisig` file.
    pub fn encode(&self) -> String {
        let mut raw = b"ED".to_vec();
        raw.extend_from_slice(&keynum(&self.key).expect("an identifier"));
        raw.extend_from_slice(&self.sig);
        format!(
            "untrusted comment: signature from rhizo secret key\n{}\ntrusted comment: {}\n{}\n",
            base64_encode(&raw),
            self.trusted,
            base64_encode(&self.global)
        )
    }

    /// Whether `key` signed `file` and this trusted comment.
    pub fn verify(&self, key: &PublicKey, file: &[u8]) -> bool {
        use ed25519_dalek::Signature as Sig;
        let prehash = Blake2b512::digest(file);
        let mut signed = self.sig.to_vec();
        signed.extend_from_slice(self.trusted.as_bytes());
        key.key
            .verify_strict(&prehash, &Sig::from_bytes(&self.sig))
            .is_ok()
            && key
                .key
                .verify_strict(&signed, &Sig::from_bytes(&self.global))
                .is_ok()
    }
}

/// What a key may sign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Module files.
    Modules,
    /// The revocation list.
    Revocation,
}

impl Purpose {
    pub fn parse(text: &str) -> Option<Purpose> {
        match text {
            "modules" => Some(Purpose::Modules),
            "revocation" => Some(Purpose::Revocation),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Purpose::Modules => "modules",
            Purpose::Revocation => "revocation",
        }
    }
}

/// A key's sidecar, `keys/<key-id>.toml`: its purpose, owner and validity
/// in seconds since 1970 (`not_after`: none, it does not end).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sidecar {
    pub purpose: Purpose,
    pub owner: String,
    pub not_before: u64,
    pub not_after: Option<u64>,
}

impl Sidecar {
    pub fn encode(&self) -> String {
        let mut doc = Toml::default();
        doc.top
            .insert("purpose".into(), Value::Str(self.purpose.name().into()));
        doc.top
            .insert("owner".into(), Value::Str(self.owner.clone()));
        doc.top
            .insert("not_before".into(), Value::Int(self.not_before));
        if let Some(t) = self.not_after {
            doc.top.insert("not_after".into(), Value::Int(t));
        }
        doc.encode()
    }

    pub fn decode(text: &str) -> Result<Sidecar, String> {
        let doc = Toml::decode(text)?;
        let int = |k: &str| match doc.top.get(k) {
            Some(Value::Int(n)) => Ok(Some(*n)),
            None => Ok(None),
            Some(Value::Str(_)) => Err(format!("`{k}` is not a number")),
        };
        let purpose = doc
            .str("purpose")
            .and_then(Purpose::parse)
            .ok_or("no `purpose` (modules or revocation)")?;
        let known = ["purpose", "owner", "not_before", "not_after"];
        if let Some(k) = doc.top.keys().find(|k| !known.contains(&k.as_str())) {
            return Err(format!("unknown key `{k}`"));
        }
        if !doc.tables.is_empty() {
            return Err("unexpected table".into());
        }
        Ok(Sidecar {
            purpose,
            owner: doc.str("owner").unwrap_or_default().into(),
            not_before: int("not_before")?.ok_or("no `not_before`")?,
            not_after: int("not_after")?,
        })
    }
}

/// A trusted key and its sidecar.
#[derive(Debug, Clone)]
pub struct Key {
    pub public: PublicKey,
    pub sidecar: Sidecar,
}

/// What `rhizo` trusts at time `now`: keys by identifier, and the
/// revocation list (its sequence number, the revoked key identifiers and
/// file digests).
#[derive(Debug, Default)]
pub struct Trust {
    pub keys: BTreeMap<String, Key>,
    pub revoked: Toml,
    pub now: u64,
}

/// The trust directory: `$RHIZO_TRUST`, else `~/.rhizo/trust`.
pub fn trust_dir() -> PathBuf {
    match std::env::var_os("RHIZO_TRUST") {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".rhizo/trust"),
    }
}

/// Refuses `path` if its group or others can write it, or if another user
/// than root or this one owns it (as ssh does with its keys).
pub fn check_private(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.mode() & 0o022 != 0 {
        return Err(format!(
            "{} is writable by its group or others; refused (chmod go-w)",
            path.display()
        ));
    }
    // SAFETY: `geteuid` has no precondition and cannot fail.
    let me = unsafe { libc::geteuid() };
    if meta.uid() != me && meta.uid() != 0 {
        return Err(format!(
            "{} is owned by user {}, neither root nor this one; refused",
            path.display(),
            meta.uid()
        ));
    }
    Ok(())
}

/// The file at `path`, refused as [`check_private`] does.
fn read_private(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => check_private(path).map(|()| Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The signing time in trusted comment `trusted`: its word
/// `timestamp:<seconds>`.
pub fn signing_time(trusted: &str) -> Option<u64> {
    trusted
        .split(' ')
        .find_map(|w| w.strip_prefix("timestamp:"))
        .and_then(|t| t.parse().ok())
}

impl Trust {
    /// The keys and revocation list of trust directory `dir` at time `now`
    /// (no list: nothing revoked, sequence 0). Refused: a directory or
    /// file others can write or own, a key without its sidecar or whose
    /// file name is not its identifier, and a list whose signature does
    /// not count.
    pub fn load(dir: &Path, now: u64) -> Result<Trust, String> {
        let mut trust = Trust {
            now,
            ..Trust::default()
        };
        let keys = dir.join("keys");
        check_private(dir)?;
        check_private(&keys)?;
        let entries = std::fs::read_dir(&keys).map_err(|e| format!("{}: {e}", keys.display()))?;
        for entry in entries {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.extension().is_none_or(|e| e != "pub") {
                continue;
            }
            let at = |e: String| format!("{}: {e}", path.display());
            let text = read_private(&path)?.ok_or_else(|| at("gone".into()))?;
            let public = PublicKey::parse(&text).map_err(at)?;
            if path.file_stem().is_none_or(|s| *s != *public.id) {
                return Err(at(format!("holds key {}", public.id)));
            }
            let side = path.with_extension("toml");
            let text = read_private(&side)?
                .ok_or_else(|| format!("{}: missing; a key needs its sidecar", side.display()))?;
            let sidecar = Sidecar::decode(&text).map_err(|e| format!("{}: {e}", side.display()))?;
            trust
                .keys
                .insert(public.id.clone(), Key { public, sidecar });
        }
        let list = dir.join("revoked.toml");
        if let Some(text) = read_private(&list)? {
            let at = |e: String| format!("{}: {e}", list.display());
            let sig_path = dir.join("revoked.toml.minisig");
            let sig = read_private(&sig_path)?
                .ok_or_else(|| at("its signature, revoked.toml.minisig, is missing".into()))?;
            let sig = Signature::parse(&sig).map_err(at)?;
            trust
                .counts(&sig, Purpose::Revocation, text.as_bytes())
                .map_err(at)?;
            if sig.trusted.split(' ').next() != Some("revoked.toml") {
                return Err(at("its signature is not for revoked.toml".into()));
            }
            trust.revoked = Toml::decode(&text).map_err(at)?;
            if !matches!(trust.revoked.top.get("sequence"), Some(Value::Int(_))) {
                return Err(at("no `sequence`".into()));
            }
        }
        Ok(trust)
    }

    /// The revocation list's sequence number (0: no list).
    pub fn sequence(&self) -> u64 {
        match self.revoked.top.get("sequence") {
            Some(Value::Int(n)) => *n,
            _ => 0,
        }
    }

    pub fn revoked(&self, kind: &str, what: &str) -> bool {
        self.revoked.tables.contains_key(&format!("{kind}.{what}"))
    }

    /// Whether signature `sig` of `bytes` counts for `purpose`: its key is
    /// trusted for that purpose and not revoked, it verifies, its signing
    /// time is within the key's validity, and that validity has not ended.
    pub fn counts(&self, sig: &Signature, purpose: Purpose, bytes: &[u8]) -> Result<(), String> {
        let id = &sig.key;
        let key = self
            .keys
            .get(id)
            .ok_or_else(|| format!("signed by key {id}, which is not trusted"))?;
        if self.revoked("key", id) {
            return Err(format!("signed by key {id}, which is revoked"));
        }
        if key.sidecar.purpose != purpose {
            return Err(format!(
                "signed by key {id}, whose purpose is {}, not {}",
                key.sidecar.purpose.name(),
                purpose.name()
            ));
        }
        if !sig.verify(&key.public, bytes) {
            return Err(format!("the signature by key {id} does not verify"));
        }
        let time = signing_time(&sig.trusted)
            .ok_or("the signature carries no signing time (timestamp:<seconds>)")?;
        let side = &key.sidecar;
        if time < side.not_before || side.not_after.is_some_and(|end| time > end) {
            return Err(format!(
                "signed at {time}, outside the validity of key {id} ({} to {})",
                side.not_before,
                side.not_after.map_or("no end".into(), |t| t.to_string())
            ));
        }
        if let Some(end) = side.not_after.filter(|&end| self.now > end) {
            return Err(format!("key {id}'s validity ended at {end}"));
        }
        Ok(())
    }

    /// Checks module file `file` against signature `sig` (a `.minisig`
    /// file's text): its manifest and digest, or why it is refused. A
    /// file is refused if it does not parse, if its signature does not
    /// count for modules ([`Trust::counts`]), if the trusted comment names
    /// another module or base, or if its digest is revoked.
    pub fn verify(&self, file: &[u8], sig: &str) -> Result<(Manifest, String), String> {
        let module = ModuleFile::parse(file)?;
        let sig = Signature::parse(sig)?;
        self.counts(&sig, Purpose::Modules, file)?;
        let m = &module.manifest;
        let mut words = sig.trusted.split(' ');
        if words.next() != Some(&format!("{}@{}", m.name(), m.version())) {
            return Err(format!(
                "the signature is for `{}`, not {}@{}",
                sig.trusted,
                m.name(),
                m.version()
            ));
        }
        let base = words.find_map(|w| w.strip_prefix("base:"));
        if base != m.base_digest() {
            return Err("the signature names another base".into());
        }
        let digest = digest(file);
        if self.revoked("digest", &digest) {
            return Err(format!("file {digest} is revoked"));
        }
        Ok((module.manifest, digest))
    }
}

/// What `rhizo module load` makes a module of: a file it admitted (task
/// 2.2).
#[derive(Debug)]
pub struct Admitted<'a> {
    pub contents: Contents<'a>,
    pub manifest: Manifest,
    /// The BLAKE2b-512 of the whole file.
    pub digest: [u8; 64],
    pub unsigned: bool,
    /// The manifest's `egress_request`.
    pub egress: rhizo_control::Egress,
    /// The manifest's `min_limits`.
    pub min: rhizo_control::Limits,
}

/// Checks module file `file` for `rhizo module load` (task 2.2, design D4)
/// before any byte of it reaches the kernel: its signature `sig` (a
/// `.minisig` file's text) under `trust`, or, loaded unsigned (`sig`
/// `None`), only that `trust`, if there is one, does not revoke its
/// digest; that it is built for `arch`; and that the modules `loaded` in
/// the VM hold its base, by digest, and not its name at its version.
///
/// The manifest's `egress_request` is an egress policy as `--egress`
/// writes it, without `model` (`none` if absent); `[min_limits]` holds
/// `memory` (bytes, or a size such as `64M`), `cpu` (nanoseconds, a time
/// such as `10s`, or `unlimited`), `sockets` and `cells`, each 0 if absent.
pub fn admit<'a>(
    file: &'a [u8],
    sig: Option<&str>,
    trust: Option<&Trust>,
    arch: &str,
    loaded: &[rhizo_control::ModuleInfo],
) -> Result<Admitted<'a>, String> {
    let module = ModuleFile::parse(file)?;
    let digest = match (sig, trust) {
        (Some(sig), Some(trust)) => trust.verify(file, sig)?.1,
        (Some(_), None) => return Err("no trust directory to check the signature with".into()),
        (None, trust) => {
            let d = digest(file);
            if trust.is_some_and(|t| t.revoked("digest", &d)) {
                return Err(format!("file {d} is revoked"));
            }
            d
        }
    };
    let m = &module.manifest;
    let built = m.doc.str("arch").unwrap_or_default();
    if built != arch {
        return Err(format!("built for {built}, and the VM is {arch}"));
    }
    if let Some(base) = m.base_digest()
        && !loaded.iter().any(|l| hex(&l.digest) == base)
    {
        let (name, version) = match m.doc.tables.get("base") {
            Some(t) => (t.get("name"), t.get("version")),
            None => (None, None),
        };
        let word = |v: Option<&Value>| match v {
            Some(Value::Str(s)) => s.clone(),
            _ => "?".into(),
        };
        return Err(format!(
            "its base module {} {} (digest {}...) is not loaded: load it first",
            word(name),
            word(version),
            &base[..16]
        ));
    }
    if loaded
        .iter()
        .any(|l| l.name == m.name().as_bytes() && l.version == m.version().as_bytes())
    {
        return Err(format!(
            "module {} {} is loaded already: unload it first",
            m.name(),
            m.version()
        ));
    }
    let egress = match m.doc.str("egress_request").unwrap_or("none") {
        "none" => rhizo_control::Egress::None,
        "full" => rhizo_control::Egress::Full,
        rules => rhizo_control::Egress::Rules(
            rules
                .split(',')
                .map(crate::tree::parse_rule)
                .collect::<Result<_, _>>()
                .map_err(|e| format!("egress_request: {e}"))?,
        ),
    };
    let min = m.doc.tables.get("min_limits");
    let part = |key: &str, text: fn(&str) -> Result<u64, String>| -> Result<u64, String> {
        match min.and_then(|t| t.get(key)) {
            None => Ok(0),
            Some(Value::Int(n)) => Ok(*n),
            Some(Value::Str(s)) => text(s).map_err(|e| format!("min_limits.{key}: {e}")),
        }
    };
    let count = |key: &str| -> Result<u32, String> {
        let n = part(key, |s| Err(format!("`{s}` is not a number")))?;
        u32::try_from(n).map_err(|_| format!("min_limits.{key}: {n} is too large"))
    };
    let min = rhizo_control::Limits {
        memory: part("memory", crate::tree::size)?,
        cpu_ns: part("cpu", |t| match t {
            "unlimited" => Ok(u64::MAX),
            t => crate::tree::time(t),
        })?,
        sockets: count("sockets")?,
        cells: count("cells")?,
    };
    let mut bytes = [0; 64];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&digest[2 * i..2 * i + 2], 16).expect("a digest");
    }
    Ok(Admitted {
        contents: module.contents,
        manifest: module.manifest,
        digest: bytes,
        unsigned: sig.is_none(),
        egress,
        min,
    })
}

/// Hexadecimal digits of a digest, as written.
pub fn digest_text(digest: &[u8; 64]) -> String {
    hex(digest)
}

/// Refuses revocation list sequence number `sequence` if it is lower than
/// the last one seen, which file `seen` keeps, and records it if it is
/// higher: an older list put back, or the list removed, is a rollback.
pub fn check_sequence(seen: &Path, sequence: u64) -> Result<(), String> {
    let last = match std::fs::read_to_string(seen) {
        Ok(text) => text
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("{}: not a number", seen.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(format!("{}: {e}", seen.display())),
    };
    if sequence < last {
        return Err(format!(
            "the revocation list's sequence number is {sequence}, lower than {last}, the last \
             seen: an older list is refused until the current one is back"
        ));
    }
    if sequence > last {
        let tmp = seen.with_extension("new");
        std::fs::write(&tmp, format!("{sequence}\n"))
            .and_then(|()| std::fs::rename(&tmp, seen))
            .map_err(|e| format!("{}: {e}", seen.display()))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use proptest::prelude::*;

    /// A key pair of minisign key number `keynum`: the signing key and the
    /// public key file's text.
    pub(crate) fn pair(seed: u8, keynum: u64) -> (SigningKey, String, [u8; 8]) {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let mut raw = b"Ed".to_vec();
        raw.extend_from_slice(&keynum.to_le_bytes());
        raw.extend_from_slice(sk.verifying_key().as_bytes());
        let text = format!(
            "untrusted comment: minisign public key\n{}\n",
            base64_encode(&raw)
        );
        (sk, text, keynum.to_le_bytes())
    }

    /// `file` signed by `sk` (key number `keynum`) with `trusted`, as
    /// `minisign -S -H` writes it.
    pub(crate) fn sign(sk: &SigningKey, keynum: [u8; 8], file: &[u8], trusted: &str) -> String {
        let sig = sk.sign(&Blake2b512::digest(file)).to_bytes();
        let mut raw = b"ED".to_vec();
        raw.extend_from_slice(&keynum);
        raw.extend_from_slice(&sig);
        let mut signed = sig.to_vec();
        signed.extend_from_slice(trusted.as_bytes());
        let global = sk.sign(&signed).to_bytes();
        format!(
            "untrusted comment: signature\n{}\ntrusted comment: {trusted}\n{}\n",
            base64_encode(&raw),
            base64_encode(&global)
        )
    }

    pub(crate) fn manifest(base: Option<&str>) -> Manifest {
        let s = |v: &str| Value::Str(v.into());
        let mut doc = Toml::default();
        for (k, v) in [
            ("name", "numpy"),
            ("version", "2.1.3"),
            ("arch", "aarch64"),
            ("interface", "repl:python"),
            ("egress_request", "none"),
        ] {
            doc.top.insert(k.into(), s(v));
        }
        let limits = Table::from([
            ("memory".to_string(), Value::Int(64 << 20)),
            ("sockets".to_string(), Value::Int(4)),
        ]);
        doc.tables.insert("min_limits".into(), limits);
        if let Some(d) = base {
            let t = Table::from([
                ("name".to_string(), s("python")),
                ("version".to_string(), s("3.13")),
                ("digest".to_string(), s(d)),
            ]);
            doc.tables.insert("base".into(), t);
        }
        Manifest::new(doc).unwrap()
    }

    /// The time the tests' trust directories are loaded at; their
    /// signatures are made at 1000.
    pub(crate) const NOW: u64 = 2000;

    /// Sets the mode of `path`.
    fn chmod(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Writes `text` to `path`, writable by its owner alone.
    fn put(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        chmod(path, 0o644);
    }

    /// A trust directory in a fresh temporary directory, with the public
    /// key files `keys` (module keys valid from 0 with no end) and the
    /// revocation list holding `revoked` (sequence 1, signed at 1000 by a
    /// revocation key of its own).
    pub(crate) fn trust(name: &str, keys: &[&str], revoked: &str) -> Trust {
        let dir = std::env::temp_dir().join(format!("rhizo-trust-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("keys")).unwrap();
        chmod(&dir, 0o755);
        chmod(&dir.join("keys"), 0o755);
        let trusted = |text: &str, purpose| {
            let id = PublicKey::parse(text).unwrap().id;
            put(&dir.join(format!("keys/{id}.pub")), text);
            let side = Sidecar {
                purpose,
                owner: "test".into(),
                not_before: 0,
                not_after: None,
            };
            put(&dir.join(format!("keys/{id}.toml")), &side.encode());
        };
        for text in keys {
            trusted(text, Purpose::Modules);
        }
        if !revoked.is_empty() {
            let (sk, pk, num) = pair(3, 0xdead);
            trusted(&pk, Purpose::Revocation);
            let list = format!("sequence = 1\n\n{revoked}");
            put(&dir.join("revoked.toml"), &list);
            let sig = sign(&sk, num, list.as_bytes(), "revoked.toml timestamp:1000");
            put(&dir.join("revoked.toml.minisig"), &sig);
        }
        let t = Trust::load(&dir, NOW).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        t
    }

    /// Spec `cell-modules`, "Tampered module" (task 2.1, design D4): a
    /// file signed by a trusted key loads; a changed byte anywhere (the
    /// snapshot, the manifest or its length), a key not trusted, a
    /// revoked key or digest, a trusted comment naming another module or
    /// base, and a signature of the whole file instead of its digest are
    /// each refused with their reason.
    #[test]
    fn module_files_are_verified() {
        let (sk, pk, num) = pair(7, 0x1122_3344_5566_7788);
        let (other, other_pk, other_num) = pair(9, 42);
        let base = digest(b"the base");
        let file = ModuleFile::build(
            &Contents::Snapshot(b"RHZSNAP1 snapshot bytes"),
            &manifest(Some(&base)),
        );
        let comment = format!("numpy@2.1.3 base:{base} timestamp:1000");
        let sig = sign(&sk, num, &file, &comment);
        let good = trust("good", &[&pk], "");
        let (m, d) = good.verify(&file, &sig).expect("verified");
        assert_eq!((m.name(), m.version()), ("numpy", "2.1.3"));
        assert_eq!(m.base_digest(), Some(base.as_str()));
        assert_eq!(d, digest(&file));
        for at in [0, 12, file.len() - 10, file.len() - 1] {
            let mut changed = file.clone();
            changed[at] ^= 1;
            assert!(good.verify(&changed, &sig).is_err(), "byte {at} changed");
        }
        let unknown = sign(&other, other_num, &file, &comment);
        let e = good.verify(&file, &unknown).unwrap_err();
        assert!(e.contains("not trusted"), "{e}");
        // A key trusted, but not the one that signed.
        let forged = sign(&other, num, &file, &comment);
        let e = good.verify(&file, &forged).unwrap_err();
        assert!(e.contains("does not verify"), "{e}");
        let both = trust("both", &[&pk, &other_pk], "");
        assert!(both.verify(&file, &unknown).is_ok());
        let e = trust(
            "key",
            &[&pk],
            "[key.1122334455667788]\nreason = \"stolen\"\n",
        )
        .verify(&file, &sig)
        .unwrap_err();
        assert!(e.contains("revoked"), "{e}");
        let list = format!("[digest.{}]\nreason = \"bad module\"\n", digest(&file));
        let e = trust("digest", &[&pk], &list)
            .verify(&file, &sig)
            .unwrap_err();
        assert!(e.contains("revoked"), "{e}");
        let elsewhere = trust(
            "elsewhere",
            &[&pk],
            &format!("[digest.{base}]\nreason = \"x\"\n"),
        );
        assert!(
            elsewhere.verify(&file, &sig).is_ok(),
            "another file revoked"
        );
        for trusted in [
            format!("numpy@2.1.4 base:{base} timestamp:1000"),
            "numpy@2.1.3 timestamp:1000".into(),
        ] {
            let e = good
                .verify(&file, &sign(&sk, num, &file, &trusted))
                .unwrap_err();
            assert!(e.contains("signature"), "{trusted}: {e}");
        }
        let legacy = sig.replacen(
            sig.lines().nth(1).unwrap(),
            &{
                let mut raw = base64_decode(sig.lines().nth(1).unwrap()).unwrap();
                raw[1] = b'd';
                base64_encode(&raw)
            },
            1,
        );
        let e = good.verify(&file, &legacy).unwrap_err();
        assert!(e.contains("BLAKE2b-512"), "{e}");
    }

    /// Spec `cell-modules`, "Tampered module" and "Delta without its
    /// base" (task 2.2): `rhizo module load` admits a signed file built
    /// for the VM's architecture, with its manifest's egress and least
    /// limits; it refuses, before any byte reaches the kernel, a changed
    /// byte, an unknown key, a revoked digest (even loaded unsigned), the
    /// other architecture, a base not loaded, and a name and version
    /// loaded already.
    #[test]
    fn module_loads_are_admitted() {
        let (sk, pk, num) = pair(7, 0x1122_3344_5566_7788);
        let (other, _, other_num) = pair(9, 42);
        let base = digest(b"the base");
        let file = ModuleFile::build(
            &Contents::Snapshot(b"RHZSNAP1 snapshot bytes"),
            &manifest(Some(&base)),
        );
        let sig = sign(
            &sk,
            num,
            &file,
            &format!("numpy@2.1.3 base:{base} timestamp:1000"),
        );
        let good = trust("admit", &[&pk], "");
        let row = |name: &str, version: &str, d: &str| rhizo_control::ModuleInfo {
            name: name.as_bytes().to_vec(),
            version: version.as_bytes().to_vec(),
            digest: core::array::from_fn(|i| u8::from_str_radix(&d[2 * i..2 * i + 2], 16).unwrap()),
            unsigned: false,
            template: 3,
            children: Vec::new(),
        };
        let loaded = [row("python", "3.13", &base)];
        let a = admit(&file, Some(&sig), Some(&good), "aarch64", &loaded).expect("admitted");
        assert!(matches!(a.contents, Contents::Snapshot(s) if s == b"RHZSNAP1 snapshot bytes"));
        assert_eq!(digest_text(&a.digest), digest(&file));
        assert!(!a.unsigned);
        assert_eq!(a.egress, rhizo_control::Egress::None);
        assert_eq!(
            (a.min.memory, a.min.sockets, a.min.cpu_ns),
            (64 << 20, 4, 0)
        );
        let refused = |file: &[u8],
                       sig: Option<&str>,
                       trust: Option<&Trust>,
                       arch,
                       loaded: &[_],
                       why: &str| {
            let e = admit(file, sig, trust, arch, loaded).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        };
        let mut changed = file.clone();
        changed[3] ^= 1;
        refused(
            &changed,
            Some(&sig),
            Some(&good),
            "aarch64",
            &loaded,
            "does not verify",
        );
        let unknown = sign(
            &other,
            other_num,
            &file,
            &format!("numpy@2.1.3 base:{base} timestamp:1000"),
        );
        refused(
            &file,
            Some(&unknown),
            Some(&good),
            "aarch64",
            &loaded,
            "not trusted",
        );
        refused(
            &file,
            Some(&sig),
            None,
            "aarch64",
            &loaded,
            "no trust directory",
        );
        let list = format!("[digest.{}]\nreason = \"bad module\"\n", digest(&file));
        let revoking = trust("admit-revoked", &[&pk], &list);
        refused(
            &file,
            Some(&sig),
            Some(&revoking),
            "aarch64",
            &loaded,
            "revoked",
        );
        refused(&file, None, Some(&revoking), "aarch64", &loaded, "revoked");
        refused(
            &file,
            Some(&sig),
            Some(&good),
            "x86_64",
            &loaded,
            "built for aarch64",
        );
        refused(
            &file,
            Some(&sig),
            Some(&good),
            "aarch64",
            &[],
            "base module python 3.13",
        );
        let twice = [loaded[0].clone(), row("numpy", "2.1.3", &base)];
        refused(
            &file,
            Some(&sig),
            Some(&good),
            "aarch64",
            &twice,
            "loaded already",
        );
        // Unsigned, with no trust directory: only the rest is checked.
        let a = admit(&file, None, None, "aarch64", &loaded).expect("unsigned");
        assert!(a.unsigned);
        // Egress and least limits as written.
        let mut m = manifest(None);
        m.doc.top.insert(
            "egress_request".into(),
            Value::Str("tcp:10.0.2.2:9,full".into()),
        );
        let bad = ModuleFile::build(&Contents::Snapshot(b"s"), &m);
        refused(&bad, None, None, "aarch64", &[], "egress_request");
        m.doc
            .top
            .insert("egress_request".into(), Value::Str("full".into()));
        m.doc.tables.insert(
            "min_limits".into(),
            Table::from([
                ("memory".to_string(), Value::Str("4M".into())),
                ("cpu".to_string(), Value::Str("10s".into())),
                ("cells".to_string(), Value::Int(1)),
            ]),
        );
        let file = ModuleFile::build(&Contents::Snapshot(b"s"), &m);
        let a = admit(&file, None, None, "aarch64", &[]).unwrap();
        assert_eq!(a.egress, rhizo_control::Egress::Full);
        assert_eq!(
            (a.min.memory, a.min.cpu_ns, a.min.sockets, a.min.cells),
            (4 << 20, 10_000_000_000, 0, 1)
        );
        m.doc.tables.insert(
            "min_limits".into(),
            Table::from([("cpu".to_string(), Value::Str("unlimited".into()))]),
        );
        let file = ModuleFile::build(&Contents::Snapshot(b"s"), &m);
        let a = admit(&file, None, None, "aarch64", &[]).unwrap();
        assert_eq!(a.min.cpu_ns, u64::MAX);
        m.doc.tables.insert(
            "min_limits".into(),
            Table::from([("sockets".to_string(), Value::Str("many".into()))]),
        );
        refused(
            &ModuleFile::build(&Contents::Snapshot(b"s"), &m),
            None,
            None,
            "aarch64",
            &[],
            "min_limits.sockets",
        );
    }

    /// A manifest is read only in its canonical form: unsorted keys, a
    /// comment, a duplicate key, a value of another type, a missing name
    /// or a base without a digest are refused (task 2.1, design D4).
    #[test]
    fn module_files_have_canonical_manifests() {
        let text = manifest(None).doc.encode();
        assert!(Toml::decode(&text).is_ok());
        assert!(
            text.starts_with("arch = \"aarch64\"\negress_request"),
            "{text}"
        );
        for bad in [
            "version = \"1\"\nname = \"a\"\n",
            "# comment\nname = \"a\"\n",
            "name = \"a\"\nname = \"b\"\n",
            "name = true\n",
            "name = 01\n",
            "name = \"a\"\n[t]\nk = 1\n",
            "name=\"a\"\n",
        ] {
            assert!(Toml::decode(bad).is_err(), "{bad:?}");
        }
        let doc = Toml::decode("arch = \"x86_64\"\nversion = \"1\"\n").unwrap();
        assert!(Manifest::new(doc).is_err(), "no name");
        let doc =
            Toml::decode("arch = \"a\"\nname = \"n\"\nversion = \"1\"\n\n[base]\nname = \"p\"\n")
                .unwrap();
        assert!(Manifest::new(doc).is_err(), "a base without its digest");
        assert!(ModuleFile::parse(&[1, 0, 0]).is_err());
        assert!(
            ModuleFile::parse(&[0, 0, 0, 1, 0, 0, 0]).is_err(),
            "length past the start"
        );
    }

    /// A file signed by the `minisign` tool itself (0.11, `minisign -S -t
    /// "numpy@2.1.3 timestamp:1734650000"`) verifies against its public
    /// key, and not once a byte changes: the format is minisign's (design
    /// D4).
    #[test]
    fn module_files_signed_by_minisign() {
        const PUBLIC: &str = "untrusted comment: minisign public key A6FD8B7003E27F5D\nRWRdf+IDcIv9pu/30v3a751Ge3NasyUd453aUdpqGCzpT6bs8S9ePaJq\n";
        const SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRURdf+IDcIv9pv4V+Z1auntKLzyLfT67mY8GP6F9WSBOT4v1NNWd78+SWCg6npH8VdFuCnlZ2+/ooYB/Q9+xOAHLQrMj72Qe2wo=\ntrusted comment: numpy@2.1.3 timestamp:1734650000\nrKE6YtWgwJQJEBqZ5bhVIyEZIpz6n7AyzmSmwvWPQNW64HXGANMAUC+0NM/3bPNt/dePBlL2whNbcw17aAqWBA==\n";
        let m = "arch = \"aarch64\"\nname = \"numpy\"\nversion = \"2.1.3\"\n";
        let mut file = b"snapshot".to_vec();
        file.extend_from_slice(m.as_bytes());
        file.extend_from_slice(&(m.len() as u32).to_le_bytes());
        let trust = trust("minisign", &[PUBLIC], "");
        assert!(trust.keys.contains_key("a6fd8b7003e27f5d"));
        let (manifest, _) = trust.verify(&file, SIGNATURE).expect("verified");
        assert_eq!((manifest.name(), manifest.version()), ("numpy", "2.1.3"));
        file[0] ^= 1;
        assert!(trust.verify(&file, SIGNATURE).is_err());
    }

    fn value() -> impl Strategy<Value = Value> {
        prop_oneof![
            any::<u64>().prop_map(Value::Int),
            "[ -~\t\n\"\\\\]{0,12}".prop_map(Value::Str),
        ]
    }

    proptest! {
        /// Any document encodes to text that decodes to it again.
        #[test]
        fn module_files_manifest_round_trip(
            top in prop::collection::btree_map("[a-z_][a-z0-9_]{0,6}", value(), 0..6),
            tables in prop::collection::btree_map(
                "[a-z][a-z0-9_]{0,4}(\\.[a-z0-9]{1,4})?",
                prop::collection::btree_map("[a-z][a-z0-9_]{0,6}", value(), 0..4),
                0..4,
            ),
        ) {
            let doc = Toml { top, tables };
            prop_assert_eq!(Toml::decode(&doc.encode()), Ok(doc));
        }
    }

    /// The lockfile of `wheels`, the first of project `A.b`, the next `c1`
    /// and on.
    fn lock_of(wheels: &[&[u8]]) -> String {
        let line = |(i, w): (usize, &&[u8])| {
            let name = if i == 0 {
                "A.b".into()
            } else {
                format!("c{i}")
            };
            // A second hash each: a pin may allow several files.
            let other = "0".repeat(64);
            format!(
                "{name}==1.0 --hash=sha256:{other} --hash=sha256:{}\n",
                sha256(w)
            )
        };
        // Not in the order of their names.
        let lines: Vec<String> = wheels.iter().enumerate().map(line).collect();
        lines.into_iter().rev().collect()
    }

    /// The module file of `wheels`, its manifest's keys changed by `change`.
    pub fn wheels_file(wheels: &[&[u8]], change: impl Fn(&mut Table)) -> Vec<u8> {
        let lock = lock_of(wheels);
        wheels_with(lock.as_bytes(), wheels, change)
    }

    fn wheels_with(lock: &[u8], wheels: &[&[u8]], change: impl Fn(&mut Table)) -> Vec<u8> {
        let mut doc = Toml::default();
        for (k, v) in [
            ("arch", "x86_64"),
            ("contents", "wheels"),
            ("lockfile_digest", &digest(lock)),
            ("name", "demo"),
            ("version", "1.0"),
        ] {
            doc.top.insert(k.into(), Value::Str(v.into()));
        }
        change(&mut doc.top);
        let contents = Contents::Wheels {
            lock,
            wheels: wheels.to_vec(),
        };
        ModuleFile::build(&contents, &Manifest::new(doc).unwrap())
    }

    /// Spec `cell-modules`, "Module files of wheels" (change
    /// `warm-up-at-load`): what was written is read, and the same lockfile
    /// gives the same file.
    #[test]
    fn module_files_of_wheels_are_read_as_written() {
        let wheels: [&[u8]; 3] = [b"one", b"", b"three"];
        let file = wheels_file(&wheels, |_| {});
        assert_eq!(file, wheels_file(&wheels, |_| {}));
        let module = ModuleFile::parse(&file).unwrap();
        assert_eq!(module.manifest.name(), "demo");
        let Contents::Wheels { lock, wheels: read } = module.contents else {
            panic!("no wheels");
        };
        assert_eq!(lock, lock_of(&wheels).as_bytes());
        assert_eq!(read, wheels);
    }

    /// Spec `cell-modules`, "Wheel that is not the pinned one", and files
    /// that end early or late.
    #[test]
    fn module_files_of_other_wheels_are_refused() {
        let (a, b): (&[u8], &[u8]) = (b"one", b"two");
        let lock = lock_of(&[a, b]);
        let refused = |file: &[u8], why: &str| {
            let e = ModuleFile::parse(file).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        };
        let with = |wheels: &[&[u8]]| wheels_with(lock.as_bytes(), wheels, |_| {});
        assert!(ModuleFile::parse(&with(&[a, b])).is_ok());
        refused(&with(&[a, b"twO"]), "the wheel of `c1` is none");
        refused(&with(&[b, a]), "the wheel of `a-b` is none");
        refused(&with(&[a]), "the wheel of `c1`: a part is missing");
        refused(&with(&[a, b, b]), "11 bytes after its last wheel");
        // Lengths past the end: a little, and more than there are addresses.
        let at = 8 + lock.len();
        for len in [100_000, u64::MAX] {
            let mut file = with(&[a, b]);
            file[at..at + 8].copy_from_slice(&len.to_le_bytes());
            refused(&file, "longer than the file");
            file[..8].copy_from_slice(&len.to_le_bytes());
            refused(&file, "its lockfile: a part is longer");
        }
        // A lockfile that is not the manifest's, or no lockfile.
        let other = |t: &mut Table| {
            t.insert("lockfile_digest".into(), Value::Str(digest(b"other")));
        };
        refused(&wheels_file(&[a], other), "not the one its manifest names");
        refused(&wheels_with(b"\xff", &[], |_| {}), "not UTF-8");
        refused(&wheels_with(b"demo", &[], |_| {}), "not a pinned");
        let unknown = |t: &mut Table| {
            t.insert("contents".into(), Value::Str("wheel".into()));
        };
        refused(&wheels_file(&[a], unknown), "does not know");
        // Every shorter file, its manifest whole.
        let file = with(&[a, b]);
        let contents = at + 2 * (8 + 3);
        for cut in 1..=contents {
            assert!(ModuleFile::parse(&file[cut..]).is_err(), "{cut}");
        }
    }
}
