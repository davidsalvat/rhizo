//! Key management (task 2.1a, design D4a of `add-cell-modules`): `rhizo
//! keys generate`, `rotate` and `revoke`, the secret key files and the
//! signing command. Everything here runs on the host; no cell, kernel or
//! builder ever sees a secret key.
//!
//! - A secret key is a minisign secret key file, encrypted with a
//!   passphrase as minisign encrypts it (scrypt with minisign's limits),
//!   in `<config>/signing/<key-id>.key`, mode 0600 (`<config>`:
//!   `$XDG_CONFIG_HOME/rhizo`, else `~/.config/rhizo`). The `minisign` tool
//!   signs with it too.
//! - Instead, `<config>/signing.toml` may name a signing command, `signer =
//!   "..."`: an HSM, a cloud KMS or a hardware token. `rhizo` runs it with
//!   `sh -c`, the key's identifier as `$1` and the message on its standard
//!   input (a file's BLAKE2b-512, then the signature followed by the
//!   trusted comment), and reads the Ed25519 signature from its standard
//!   output as 128 hexadecimal digits. Each signature is checked against
//!   the trusted public key before it is written.
//! - The revocation list's last sequence number seen is kept in the state
//!   directory (`<state>/trust-sequence`); a lower one is a rollback.
//! - The catalogue, which `rotate` re-signs, is `$RHIZO_CATALOGUE`, else
//!   `~/.rhizo/catalogue`: module files `*.rzmod` with their `.minisig`.

use crate::module::{self, Purpose, Sidecar, Signature, Trust, Value};
use blake2::{Blake2b256, Blake2b512, Digest};
use ed25519_dalek::{Signer as _, SigningKey};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The scrypt limits minisign encrypts every secret key with
/// (libsodium's "sensitive" ones: 1 GiB of memory).
pub const OPSLIMIT: u64 = 33_554_432;
pub const MEMLIMIT: u64 = 1_073_741_824;

/// Default grace period of `rotate`: 30 days.
pub const GRACE: u64 = 30 * 86_400;

/// Where key management reads and writes.
#[derive(Debug, Clone)]
pub struct Paths {
    /// The trust directory (public keys, sidecars, revocation list).
    pub trust: PathBuf,
    /// `<config>`: `signing/` and `signing.toml`.
    pub config: PathBuf,
    /// The last revocation list sequence number seen.
    pub seen: PathBuf,
    /// Signed module files, re-signed by `rotate`.
    pub catalogue: PathBuf,
}

impl Paths {
    /// The paths of this host, the sequence number in state directory
    /// `state`.
    pub fn resolve(state: &Path) -> Paths {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        Paths {
            trust: module::trust_dir(),
            config: var("XDG_CONFIG_HOME")
                .unwrap_or_else(|| home.join(".config"))
                .join("rhizo"),
            seen: state.join("trust-sequence"),
            catalogue: var("RHIZO_CATALOGUE").unwrap_or_else(|| home.join(".rhizo/catalogue")),
        }
    }

    fn secret(&self, id: &str) -> PathBuf {
        self.config.join(format!("signing/{id}.key"))
    }

    fn key(&self, id: &str, ext: &str) -> PathBuf {
        self.trust.join(format!("keys/{id}.{ext}"))
    }

    /// The trust directory at time `now`, its revocation list checked
    /// against the last sequence number seen (and recorded when higher).
    pub fn load(&self, now: u64) -> Result<Trust, String> {
        let trust = Trust::load(&self.trust, now)?;
        module::check_sequence(&self.seen, trust.sequence())?;
        Ok(trust)
    }
}

/// The time now, in seconds since 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `N` bytes from the kernel's random source.
pub fn random<const N: usize>() -> Result<[u8; N], String> {
    const { assert!(N <= 256, "more may come in parts") };
    let mut out = [0; N];
    // The kernel's own, with no file: a confined process has none.
    // SAFETY: `out` is writable for its `N` bytes.
    match unsafe { libc::getrandom(out.as_mut_ptr().cast(), N, 0) } {
        n if n == N as isize => Ok(out),
        _ => Err(format!("random bytes: {}", std::io::Error::last_os_error())),
    }
}

/// scrypt's `log2(N)`, `r` and `p` for libsodium's limits, as
/// `crypto_pwhash_scryptsalsa208sha256` picks them; refused above 2 GiB
/// of memory.
fn scrypt_params(ops: u64, mem: u64) -> Result<scrypt::Params, String> {
    let ops = ops.max(32_768);
    let r = 8u64;
    let log2 = |max_n: u64| (1..63).find(|&n| 1u64 << n > max_n / 2).unwrap_or(63);
    let (log_n, p) = if ops < mem / 32 {
        (log2(ops / (r * 4)), 1)
    } else {
        let log_n = log2(mem / (r * 128));
        let rp = ((ops / 4) >> log_n).min(0x3fff_ffff);
        (log_n, (rp / r).max(1))
    };
    if log_n > 21 || p > 64 {
        return Err("the secret key asks for more than 2 GiB of scrypt memory".into());
    }
    scrypt::Params::new(log_n as u8, r as u32, p as u32).map_err(|e| e.to_string())
}

/// A secret signing key: its minisign key number and Ed25519 key.
#[derive(Debug)]
pub struct SecretKey {
    pub keynum: [u8; 8],
    key: SigningKey,
}

impl SecretKey {
    /// A new key from the kernel's random source.
    pub fn generate() -> Result<SecretKey, String> {
        Ok(SecretKey {
            keynum: random()?,
            key: SigningKey::from_bytes(&random()?),
        })
    }

    pub fn public(&self) -> module::PublicKey {
        module::PublicKey::new(self.keynum, self.key.verifying_key())
    }

    /// minisign's checksum of the key: BLAKE2b-256 of the algorithm, the
    /// key number and the secret key (seed then public key).
    fn checksum(&self) -> [u8; 32] {
        let mut h = Blake2b256::new();
        h.update(b"Ed");
        h.update(self.keynum);
        h.update(self.key.to_keypair_bytes());
        h.finalize().into()
    }

    /// The 104 bytes minisign encrypts: key number, secret key, checksum.
    fn plain(&self) -> Vec<u8> {
        let mut out = self.keynum.to_vec();
        out.extend_from_slice(&self.key.to_keypair_bytes());
        out.extend_from_slice(&self.checksum());
        out
    }

    /// The text of its secret key file, encrypted with `passphrase` and
    /// scrypt `salt` under libsodium's limits `ops` and `mem`.
    pub fn encrypt(&self, passphrase: &[u8], salt: [u8; 32], ops: u64, mem: u64) -> String {
        let mut stream = [0u8; 104];
        let params = scrypt_params(ops, mem).expect("limits rhizo chose");
        scrypt::scrypt(passphrase, &salt, &params, &mut stream).expect("104 bytes");
        let mut raw = b"EdScB2".to_vec();
        raw.extend_from_slice(&salt);
        raw.extend_from_slice(&ops.to_le_bytes());
        raw.extend_from_slice(&mem.to_le_bytes());
        raw.extend(self.plain().iter().zip(stream).map(|(a, b)| a ^ b));
        format!(
            "untrusted comment: minisign encrypted secret key\n{}\n",
            module::base64_encode(&raw)
        )
    }

    /// The key of secret key file `text`, decrypted with `passphrase`.
    pub fn decrypt(text: &str, passphrase: &[u8]) -> Result<SecretKey, String> {
        let bad = || "not a minisign encrypted secret key".to_string();
        let raw = text
            .lines()
            .nth(1)
            .and_then(module::base64_decode)
            .ok_or_else(bad)?;
        if raw.len() != 158 || &raw[..6] != b"EdScB2" {
            return Err(bad());
        }
        let le = |at: usize| u64::from_le_bytes(raw[at..at + 8].try_into().expect("8"));
        let mut plain = [0u8; 104];
        scrypt::scrypt(
            passphrase,
            &raw[6..38],
            &scrypt_params(le(38), le(46))?,
            &mut plain,
        )
        .expect("104 bytes");
        for (p, c) in plain.iter_mut().zip(&raw[54..]) {
            *p ^= c;
        }
        let pair: [u8; 64] = plain[8..72].try_into().expect("64");
        let key = SigningKey::from_keypair_bytes(&pair).map_err(|_| "wrong passphrase")?;
        let sk = SecretKey {
            keynum: plain[..8].try_into().expect("8"),
            key,
        };
        if sk.checksum()[..] != plain[72..] {
            return Err("wrong passphrase".into());
        }
        Ok(sk)
    }
}

/// What signs for a key: its secret key, or the signing command.
#[derive(Debug)]
pub enum Signer {
    Key(SecretKey),
    Command { cmd: String, id: String },
}

impl Signer {
    /// The signer of key `id`: the signing command if `signing.toml` names
    /// one, else its secret key file, decrypted with the passphrase
    /// `passphrase` asks for.
    pub fn of(
        paths: &Paths,
        id: &str,
        passphrase: impl FnOnce(&str) -> Result<String, String>,
    ) -> Result<Signer, String> {
        let config = paths.config.join("signing.toml");
        match fs::read_to_string(&config) {
            Ok(text) => {
                let at = |e: &str| format!("{}: {e}", config.display());
                let doc = module::Toml::decode(&text).map_err(|e| at(&e))?;
                let cmd = doc.str("signer").ok_or_else(|| at("no `signer`"))?;
                return Ok(Signer::Command {
                    cmd: cmd.into(),
                    id: id.into(),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", config.display())),
        }
        let path = paths.secret(id);
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        check_secret(&path)?;
        let pass = passphrase(&format!("Passphrase of key {id}: "))?;
        let key = SecretKey::decrypt(&text, pass.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if key.public().id != id {
            return Err(format!("{}: holds another key", path.display()));
        }
        Ok(Signer::Key(key))
    }

    pub fn id(&self) -> String {
        match self {
            Signer::Key(k) => k.public().id,
            Signer::Command { id, .. } => id.clone(),
        }
    }

    /// The Ed25519 signature of `message`.
    fn sign(&self, message: &[u8]) -> Result<[u8; 64], String> {
        let (cmd, id) = match self {
            Signer::Key(k) => return Ok(k.key.sign(message).to_bytes()),
            Signer::Command { cmd, id } => (cmd, id),
        };
        let mut child = std::process::Command::new("sh")
            .args(["-c", cmd, "rhizo-sign", id])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("signing command: {e}"))?;
        // A command that ends without reading it fails below, by its
        // status or its output.
        let _ = child.stdin.take().expect("piped").write_all(message);
        let out = child
            .wait_with_output()
            .map_err(|e| format!("signing command: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let hex = text.trim();
        let bytes: Option<Vec<u8>> = (out.status.success() && hex.len() == 128)
            .then(|| {
                (0..64)
                    .map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok())
                    .collect()
            })
            .flatten();
        bytes
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| format!("signing command failed ({})", out.status))
    }

    /// The `.minisig` text of `bytes` with trusted comment `trusted`,
    /// checked against key `public`.
    pub fn minisig(
        &self,
        public: &module::PublicKey,
        bytes: &[u8],
        trusted: &str,
    ) -> Result<String, String> {
        let sig = self.sign(&Blake2b512::digest(bytes))?;
        let mut global = sig.to_vec();
        global.extend_from_slice(trusted.as_bytes());
        let sig = Signature::new(&self.id(), sig, trusted, self.sign(&global)?);
        if public.id != self.id() || !sig.verify(public, bytes) {
            return Err(format!(
                "the signature by key {} does not verify",
                self.id()
            ));
        }
        Ok(sig.encode())
    }
}

/// Refuses secret key file `path` unless only its owner can read it.
fn check_secret(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    module::check_private(path)?;
    let mode = fs::metadata(path).map_err(|e| e.to_string())?.mode();
    if mode & 0o077 != 0 {
        return Err(format!(
            "{} can be read by others; refused (chmod 600)",
            path.display()
        ));
    }
    Ok(())
}

/// Makes directory `dir` (and its parents) with `mode` if it is missing.
fn make_dir(dir: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if dir.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(dir)
        .and_then(|()| fs::set_permissions(dir, fs::Permissions::from_mode(mode)))
        .map_err(|e| format!("{}: {e}", dir.display()))
}

/// Writes `text` to `path` with `mode`: a new file if `new`, else in
/// place of the old one at once (a temporary file renamed).
pub fn write(path: &Path, text: &str, mode: u32, new: bool) -> Result<(), String> {
    if new {
        return create(path, text, mode).map_err(|e| format!("{}: {e}", path.display()));
    }
    let staged = stage(path, text, mode)?;
    fs::rename(&staged, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes `text` beside `path`, whose place the file returned is to take.
fn stage(path: &Path, text: &str, mode: u32) -> Result<PathBuf, String> {
    let tmp = path.with_extension("new");
    let _ = fs::remove_file(&tmp);
    create(&tmp, text, mode).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(tmp)
}

/// Writes `text` to a file of `mode` that is not there yet.
fn create(path: &Path, text: &str, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = fs::OpenOptions::new();
    let mut f = options.write(true).create_new(true).mode(mode).open(path)?;
    f.write_all(text.as_bytes())
}

/// `rhizo keys generate`: a new key pair for `purpose`. The secret key is
/// written encrypted with `passphrase` (scrypt limits `ops`, `mem`), the
/// public key trusted with its sidecar, valid from `now` for `days` (no
/// end: none).
pub fn generate(
    paths: &Paths,
    purpose: Purpose,
    owner: &str,
    days: Option<u64>,
    passphrase: &str,
    now: u64,
    (ops, mem): (u64, u64),
) -> Result<SecretKey, String> {
    if passphrase.is_empty() {
        return Err("a secret key needs a passphrase".into());
    }
    let key = SecretKey::generate()?;
    let id = key.public().id;
    make_dir(&paths.config.join("signing"), 0o700)?;
    make_dir(&paths.trust.join("keys"), 0o755)?;
    let text = key.encrypt(passphrase.as_bytes(), random()?, ops, mem);
    write(&paths.secret(&id), &text, 0o600, true)?;
    write(&paths.key(&id, "pub"), &key.public().encode(), 0o644, true)?;
    let sidecar = Sidecar {
        purpose,
        owner: owner.into(),
        not_before: now,
        not_after: days.map(|d| now + d * 86_400),
    };
    write(&paths.key(&id, "toml"), &sidecar.encode(), 0o644, true)?;
    Ok(key)
}

/// Trusted comment `trusted` with its signing time made `now`.
fn retimed(trusted: &str, now: u64) -> String {
    let mut words: Vec<String> = trusted
        .split(' ')
        .filter(|w| !w.starts_with("timestamp:"))
        .map(String::from)
        .collect();
    words.push(format!("timestamp:{now}"));
    words.join(" ")
}

/// Module file `file`, whose signature `sig` counts under `trust`, signed
/// again by `signer` at `trust.now`: the same trusted comment, with the
/// new signing time. The file itself does not change.
pub fn resign(trust: &Trust, signer: &Signer, file: &[u8], sig: &str) -> Result<String, String> {
    trust.verify(file, sig)?;
    let id = signer.id();
    let key = trust
        .keys
        .get(&id)
        .filter(|k| k.sidecar.purpose == Purpose::Modules)
        .ok_or_else(|| format!("key {id} is not trusted for modules"))?;
    let old = Signature::parse(sig)?;
    signer.minisig(&key.public, file, &retimed(&old.trusted, trust.now))
}

/// `rhizo keys rotate OLD`: a new module key (passphrase `passphrase`),
/// trusted; every catalogue file signed by `old` re-signed by it; and
/// `old`'s validity ending `grace` seconds from `now`. Returns the new
/// key's identifier, the files re-signed, and those signed by `old` that
/// were not, with why (their signature no longer counts, or they are
/// revoked).
pub fn rotate(
    paths: &Paths,
    old: &str,
    grace: u64,
    passphrase: &str,
    now: u64,
    limits: (u64, u64),
) -> Result<Rotated, String> {
    let trust = paths.load(now)?;
    let side = match trust.keys.get(old) {
        Some(k) if k.sidecar.purpose == Purpose::Modules => k.sidecar.clone(),
        Some(_) => return Err(format!("key {old} is not a module key")),
        None => return Err(format!("key {old} is not trusted")),
    };
    let key = generate(
        paths,
        Purpose::Modules,
        &side.owner,
        None,
        passphrase,
        now,
        limits,
    )?;
    let trust = paths.load(now)?;
    let signer = Signer::Key(key);
    let (mut resigned, mut refused) = (Vec::new(), Vec::new());
    let mut files: Vec<PathBuf> = match fs::read_dir(&paths.catalogue) {
        Ok(entries) => entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "rzmod"))
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("{}: {e}", paths.catalogue.display())),
    };
    files.sort();
    for path in files {
        let sig_path = PathBuf::from(format!("{}.minisig", path.display()));
        let Ok(sig) = fs::read_to_string(&sig_path) else {
            continue;
        };
        if Signature::parse(&sig).is_ok_and(|s| s.key == old) {
            let file = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            match resign(&trust, &signer, &file, &sig) {
                Ok(new) => {
                    write(&sig_path, &new, 0o644, false)?;
                    resigned.push(path);
                }
                Err(e) => refused.push((path, e)),
            }
        }
    }
    let end = side.not_after.map_or(now + grace, |t| t.min(now + grace));
    let sidecar = Sidecar {
        not_after: Some(end),
        ..side
    };
    write(&paths.key(old, "toml"), &sidecar.encode(), 0o644, false)?;
    Ok(Rotated {
        key: signer.id(),
        resigned,
        refused,
    })
}

/// What `rotate` did.
#[derive(Debug)]
pub struct Rotated {
    /// The new key.
    pub key: String,
    pub resigned: Vec<PathBuf>,
    /// Files signed by the old key left as they were, with why.
    pub refused: Vec<(PathBuf, String)>,
}

/// `rhizo keys revoke`: `keys` and `digests` added to the revocation list
/// with `reason`, its sequence number increased, and the list signed by
/// revocation key `by` (default: the only one trusted). Returns the new
/// sequence number.
pub fn revoke(
    paths: &Paths,
    keys: &[String],
    digests: &[String],
    reason: &str,
    by: Option<&str>,
    passphrase: impl FnOnce(&str) -> Result<String, String>,
    now: u64,
) -> Result<u64, String> {
    if keys.is_empty() && digests.is_empty() {
        return Err("nothing to revoke: give --key or --digest".into());
    }
    if let Some(k) = keys.iter().find(|k| module::keynum(k).is_none()) {
        return Err(format!(
            "`{k}` is not a key identifier (16 hexadecimal digits)"
        ));
    }
    if let Some(d) = digests.iter().find(|d| !module::is_digest(d)) {
        return Err(format!("`{d}` is not a digest (128 hexadecimal digits)"));
    }
    let trust = paths.load(now)?;
    let revokers: Vec<&String> = trust
        .keys
        .iter()
        .filter(|(_, k)| k.sidecar.purpose == Purpose::Revocation)
        .map(|(id, _)| id)
        .collect();
    let id = match (by, revokers.as_slice()) {
        (Some(id), _) => id.to_string(),
        (None, [id]) => id.to_string(),
        (None, []) => {
            return Err("no revocation key is trusted (keys generate --purpose revocation)".into());
        }
        (None, _) => return Err("several revocation keys are trusted: choose one with --by".into()),
    };
    let key = trust
        .keys
        .get(&id)
        .filter(|k| k.sidecar.purpose == Purpose::Revocation)
        .ok_or_else(|| format!("key {id} is not a trusted revocation key"))?;
    let mut list = trust.revoked.clone();
    let sequence = trust.sequence() + 1;
    list.top.insert("sequence".into(), Value::Int(sequence));
    let entry = module::Table::from([
        ("date".to_string(), Value::Int(now)),
        ("reason".to_string(), Value::Str(reason.into())),
    ]);
    for (kind, what) in keys
        .iter()
        .map(|k| ("key", k))
        .chain(digests.iter().map(|d| ("digest", d)))
    {
        list.tables.insert(format!("{kind}.{what}"), entry.clone());
    }
    let text = list.encode();
    let signer = Signer::of(paths, &id, passphrase)?;
    let sig = signer.minisig(
        &key.public,
        text.as_bytes(),
        &format!("revoked.toml timestamp:{now}"),
    )?;
    // Both on disk before either takes its place: one without the other
    // fits nothing, and every module would be refused.
    let list = paths.trust.join("revoked.toml");
    let list_sig = paths.trust.join("revoked.toml.minisig");
    let staged = [
        (stage(&list_sig, &sig, 0o644)?, &list_sig),
        (stage(&list, &text, 0o644)?, &list),
    ];
    for (new, to) in staged {
        fs::rename(&new, to).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    paths.load(now)?;
    Ok(sequence)
}

/// A passphrase read from the terminal without echo, or a line of the
/// standard input when it is not a terminal.
pub fn read_passphrase(prompt: &str) -> Result<String, String> {
    use std::io::BufRead;
    eprint!("{prompt}");
    // SAFETY: `isatty` only asks about descriptor 0.
    let tty = unsafe { libc::isatty(0) } == 1;
    // SAFETY: a zeroed `termios` is a plain value for `tcgetattr` to fill.
    let mut saved: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `saved` is a `termios` `tcgetattr` may write.
    let quiet = tty && unsafe { libc::tcgetattr(0, &mut saved) } == 0;
    if quiet {
        let mut off = saved;
        off.c_lflag &= !libc::ECHO;
        // SAFETY: `off` is the terminal's own state with echo cleared.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &off) };
    }
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    if quiet {
        // SAFETY: `saved` is the terminal's state as `tcgetattr` read it.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &saved) };
        eprintln!();
    }
    match read {
        Ok(0) => Err("no passphrase given".into()),
        Ok(_) => Ok(line.trim_end_matches(['\n', '\r']).to_string()),
        Err(e) => Err(format!("passphrase: {e}")),
    }
}

/// A new passphrase, asked twice.
pub fn new_passphrase() -> Result<String, String> {
    let first = read_passphrase("Passphrase of the new secret key: ")?;
    if read_passphrase("Again: ")? != first {
        return Err("the passphrases differ".into());
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::{Contents, Manifest, ModuleFile, Toml};

    /// scrypt limits that keep the tests fast (N = 2^10, 1 MiB).
    const LOW: (u64, u64) = (32_768, 16 << 20);
    const PASS: &str = "correct horse";

    fn pass(_: &str) -> Result<String, String> {
        Ok(PASS.into())
    }

    /// Fresh paths in a temporary directory named after `name`.
    fn paths(name: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!("rhizo-keys-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        make_dir(&dir.join("state"), 0o700).unwrap();
        Paths {
            trust: dir.join("trust"),
            config: dir.join("config"),
            seen: dir.join("state/trust-sequence"),
            catalogue: dir.join("catalogue"),
        }
    }

    fn chmod(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A module file of `name` 2.1.3.
    fn module(name: &str) -> Vec<u8> {
        let text = format!("arch = \"aarch64\"\nname = \"{name}\"\nversion = \"2.1.3\"\n");
        let manifest = Manifest::new(Toml::decode(&text).unwrap()).unwrap();
        ModuleFile::build(&Contents::Snapshot(b"RHZSNAP1 snapshot bytes"), &manifest)
    }

    /// `bytes` signed by `key` with trusted comment `trusted`.
    fn sign_as(key: &SecretKey, bytes: &[u8], trusted: &str) -> String {
        let copy = SecretKey {
            keynum: key.keynum,
            key: key.key.clone(),
        };
        Signer::Key(copy)
            .minisig(&key.public(), bytes, trusted)
            .unwrap()
    }

    /// Module file `file` of `name` 2.1.3 signed by `key` at `at`.
    fn signed(key: &SecretKey, file: &[u8], name: &str, at: u64) -> String {
        sign_as(key, file, &format!("{name}@2.1.3 timestamp:{at}"))
    }

    /// The secret key file is minisign's: it decrypts with its passphrase
    /// only, and minisign's own limits make scrypt's N = 2^20, r = 8,
    /// p = 1 (1 GiB), as libsodium picks them; a file asking for more
    /// memory than 2 GiB is refused before scrypt runs.
    #[test]
    fn keys_secret_files_round_trip() {
        let key = SecretKey::generate().unwrap();
        let text = key.encrypt(PASS.as_bytes(), [7; 32], LOW.0, LOW.1);
        assert!(text.starts_with("untrusted comment: minisign encrypted secret key\n"));
        let back = SecretKey::decrypt(&text, PASS.as_bytes()).unwrap();
        assert_eq!(back.public().id, key.public().id);
        assert_eq!(back.key.to_bytes(), key.key.to_bytes());
        let e = SecretKey::decrypt(&text, b"wrong").unwrap_err();
        assert!(e.contains("wrong passphrase"), "{e}");
        let p = scrypt_params(OPSLIMIT, MEMLIMIT).unwrap();
        assert_eq!((p.log_n(), p.r(), p.p()), (20, 8, 1));
        let p = scrypt_params(LOW.0, LOW.1).unwrap();
        assert_eq!((p.log_n(), p.r(), p.p()), (10, 8, 1));
        let mut raw = module::base64_decode(text.lines().nth(1).unwrap()).unwrap();
        raw[38..46].copy_from_slice(&(1u64 << 40).to_le_bytes());
        raw[46..54].copy_from_slice(&(1u64 << 40).to_le_bytes());
        let huge = format!("untrusted comment: x\n{}\n", module::base64_encode(&raw));
        let e = SecretKey::decrypt(&huge, PASS.as_bytes()).unwrap_err();
        assert!(e.contains("2 GiB"), "{e}");
    }

    /// Spec `cell-modules`, "Rotation" (design D4a): after `rotate` with a
    /// grace period of 30 days, the catalogue's file is re-signed by the
    /// new key and loads after the grace period; a file signed only by the
    /// old key loads until the grace period ends and not after.
    #[test]
    fn keys_rotation() {
        let p = paths("rotation");
        let old = generate(&p, Purpose::Modules, "ops", None, PASS, 1000, LOW).unwrap();
        let old_id = old.public().id;
        make_dir(&p.catalogue, 0o755).unwrap();
        let in_catalogue = module("numpy");
        let elsewhere = module("scipy");
        let cat = p.catalogue.join("numpy.rzmod");
        let cat_sig = p.catalogue.join("numpy.rzmod.minisig");
        fs::write(&cat, &in_catalogue).unwrap();
        fs::write(&cat_sig, signed(&old, &in_catalogue, "numpy", 1000)).unwrap();
        let other_sig = signed(&old, &elsewhere, "scipy", 1000);
        let trust = p.load(1500).unwrap();
        assert!(trust.verify(&elsewhere, &other_sig).is_ok());

        let done = rotate(&p, &old_id, GRACE, PASS, 2000, LOW).unwrap();
        assert_ne!(done.key, old_id);
        assert_eq!(done.resigned, vec![cat.clone()]);
        assert!(done.refused.is_empty());
        let new_sig = fs::read_to_string(&cat_sig).unwrap();
        let parsed = Signature::parse(&new_sig).unwrap();
        assert_eq!(parsed.key, done.key);
        assert_eq!(parsed.trusted, "numpy@2.1.3 timestamp:2000");
        assert_eq!(
            fs::read(&cat).unwrap(),
            in_catalogue,
            "the file is unchanged"
        );
        // The new key's secret file signs too.
        assert!(matches!(
            Signer::of(&p, &done.key, pass),
            Ok(Signer::Key(_))
        ));

        let within = p.load(2000 + GRACE).unwrap();
        assert!(within.verify(&in_catalogue, &new_sig).is_ok());
        assert!(
            within.verify(&elsewhere, &other_sig).is_ok(),
            "in the grace period"
        );
        let after = p.load(2000 + GRACE + 1).unwrap();
        assert!(after.verify(&in_catalogue, &new_sig).is_ok());
        let e = after.verify(&elsewhere, &other_sig).unwrap_err();
        assert!(e.contains("ended"), "{e}");
        // Signed by the old key after the grace period, it is refused too.
        let late = signed(&old, &elsewhere, "scipy", 2000 + GRACE + 1);
        assert!(within.verify(&elsewhere, &late).is_err());
        assert!(rotate(&p, "0000000000000000", GRACE, PASS, 3000, LOW).is_err());
        fs::remove_dir_all(p.trust.parent().unwrap()).unwrap();
    }

    /// Spec `cell-modules`, "Rollback refused" (design D4a): each `revoke`
    /// raises the list's sequence number and signs it with the revocation
    /// key; an older list put back, the list removed, a changed list and a
    /// list signed by a module key are refused, and the current list
    /// loads again once it is back. What it revokes is refused.
    #[test]
    fn keys_rollback_refused() {
        let p = paths("rollback");
        let modules = generate(&p, Purpose::Modules, "ops", None, PASS, 1000, LOW).unwrap();
        generate(&p, Purpose::Revocation, "ops", None, PASS, 1000, LOW).unwrap();
        let file = module("numpy");
        let sig = signed(&modules, &file, "numpy", 1000);
        assert!(p.load(1050).unwrap().verify(&file, &sig).is_ok());
        let none: [String; 0] = [];
        assert!(
            revoke(&p, &none, &none, "x", None, pass, 1100).is_err(),
            "nothing"
        );
        let bad = ["xyz".to_string()];
        assert!(revoke(&p, &bad, &none, "x", None, pass, 1100).is_err());

        let digest = [module::digest(&file)];
        assert_eq!(
            revoke(&p, &none, &digest, "bad module", None, pass, 1100),
            Ok(1)
        );
        let e = p.load(1150).unwrap().verify(&file, &sig).unwrap_err();
        assert!(e.contains("revoked"), "{e}");
        let list = p.trust.join("revoked.toml");
        let list_sig = p.trust.join("revoked.toml.minisig");
        let first = (fs::read(&list).unwrap(), fs::read(&list_sig).unwrap());
        let stolen = [modules.public().id];
        assert_eq!(
            revoke(&p, &stolen, &none, "stolen", None, pass, 1200),
            Ok(2)
        );
        let current = (fs::read(&list).unwrap(), fs::read(&list_sig).unwrap());
        assert!(p.load(1250).unwrap().revoked("key", &stolen[0]));

        let put = |(l, s): &(Vec<u8>, Vec<u8>)| {
            fs::write(&list, l).unwrap();
            fs::write(&list_sig, s).unwrap();
        };
        put(&first);
        let e = p.load(1300).unwrap_err();
        assert!(e.contains("lower than 2"), "{e}");
        put(&current);
        assert_eq!(p.load(1300).unwrap().sequence(), 2);
        fs::remove_file(&list).unwrap();
        fs::remove_file(&list_sig).unwrap();
        assert!(
            p.load(1300).unwrap_err().contains("lower than 2"),
            "list removed"
        );
        let mut changed = current.clone();
        let at = changed.0.len() - 3;
        changed.0[at] ^= 1;
        put(&changed);
        assert!(p.load(1300).unwrap_err().contains("does not verify"));
        let by_module = sign_as(&modules, &current.0, "revoked.toml timestamp:1000");
        put(&(current.0.clone(), by_module.into_bytes()));
        assert!(p.load(1300).unwrap_err().contains("purpose"));
        put(&current);
        assert!(p.load(1300).is_ok());
        fs::remove_dir_all(p.trust.parent().unwrap()).unwrap();
    }

    /// A revocation that cannot be written whole (a full disk, here a
    /// directory in the way) changes nothing: the list before it still loads
    /// and can be added to.
    #[test]
    fn keys_a_revocation_is_written_whole_or_not_at_all() {
        let p = paths("whole");
        generate(&p, Purpose::Revocation, "ops", None, PASS, 1000, LOW).unwrap();
        let revoked = |digest: char, now| {
            let digest = [digest.to_string().repeat(128)];
            revoke(&p, &[], &digest, "bad module", None, pass, now)
        };
        assert_eq!(revoked('a', 1100), Ok(1));
        for in_the_way in ["revoked.toml.new", "revoked.new"] {
            let in_the_way = p.trust.join(in_the_way);
            fs::create_dir(&in_the_way).unwrap();
            assert!(revoked('b', 1200).is_err());
            fs::remove_dir(&in_the_way).unwrap();
            assert_eq!(p.load(1200).map(|t| t.sequence()), Ok(1));
        }
        assert_eq!(revoked('b', 1300), Ok(2));
        fs::remove_dir_all(p.trust.parent().unwrap()).unwrap();
    }

    /// Spec `cell-modules`, "Signing keys" (design D4a): a trust directory,
    /// a key file or a sidecar its group or others can write is refused,
    /// and so is a secret key file others can read.
    #[test]
    fn keys_writable_trust_directory_refused() {
        let p = paths("writable");
        let key = generate(&p, Purpose::Modules, "ops", None, PASS, 1000, LOW).unwrap();
        let id = key.public().id;
        assert!(p.load(1000).is_ok());
        for (path, mode) in [
            (p.trust.clone(), 0o775),
            (p.trust.join("keys"), 0o757),
            (p.key(&id, "pub"), 0o664),
            (p.key(&id, "toml"), 0o646),
        ] {
            use std::os::unix::fs::PermissionsExt;
            let was = fs::metadata(&path).unwrap().permissions().mode();
            chmod(&path, mode);
            let e = p.load(1000).unwrap_err();
            assert!(e.contains("writable"), "{}: {e}", path.display());
            chmod(&path, was);
            assert!(p.load(1000).is_ok());
        }
        fs::remove_file(p.key(&id, "toml")).unwrap();
        assert!(p.load(1000).unwrap_err().contains("sidecar"));
        assert!(Signer::of(&p, &id, pass).is_ok());
        chmod(&p.secret(&id), 0o640);
        let e = Signer::of(&p, &id, pass).unwrap_err();
        assert!(e.contains("read by others"), "{e}");
        chmod(&p.secret(&id), 0o600);
        let e = Signer::of(&p, &id, |_| Ok("wrong".into())).unwrap_err();
        assert!(e.contains("wrong passphrase"), "{e}");
        fs::remove_dir_all(p.trust.parent().unwrap()).unwrap();
    }

    /// Spec `cell-modules`, "Signing keys" (design D4a): a signature made
    /// before its key's `not_before` or after its `not_after`, one without
    /// a signing time, any signature once the validity ended, and a module
    /// signed by a revocation key are refused.
    #[test]
    fn keys_signature_outside_validity_refused() {
        let p = paths("validity");
        let t0 = 1_000_000;
        let key = generate(&p, Purpose::Modules, "ops", Some(10), PASS, t0, LOW).unwrap();
        let end = t0 + 10 * 86_400;
        let file = module("numpy");
        let trust = p.load(t0 + 5).unwrap();
        assert!(
            trust
                .verify(&file, &signed(&key, &file, "numpy", t0))
                .is_ok()
        );
        for at in [t0 - 1, end + 1] {
            let e = trust
                .verify(&file, &signed(&key, &file, "numpy", at))
                .unwrap_err();
            assert!(e.contains("outside the validity"), "{at}: {e}");
        }
        let untimed = sign_as(&key, &file, "numpy@2.1.3");
        assert!(
            trust
                .verify(&file, &untimed)
                .unwrap_err()
                .contains("signing time")
        );
        let e = p
            .load(end + 1)
            .unwrap()
            .verify(&file, &signed(&key, &file, "numpy", end))
            .unwrap_err();
        assert!(e.contains("ended"), "{e}");
        let revoker = generate(&p, Purpose::Revocation, "ops", None, PASS, t0, LOW).unwrap();
        let e = p
            .load(t0 + 5)
            .unwrap()
            .verify(&file, &signed(&revoker, &file, "numpy", t0))
            .unwrap_err();
        assert!(e.contains("purpose"), "{e}");
        fs::remove_dir_all(p.trust.parent().unwrap()).unwrap();
    }

    /// Design D4a: with a signing command in `signing.toml`, `rhizo` gives
    /// it the key's identifier and each message, and writes the signature
    /// it prints, the same as the key file's; a command that fails or
    /// prints another key's signature is refused.
    #[test]
    fn keys_signing_command() {
        let p = paths("command");
        let key = generate(&p, Purpose::Modules, "ops", None, PASS, 1000, LOW).unwrap();
        let id = key.public().id;
        let file = module("numpy");
        let trusted = "numpy@2.1.3 timestamp:1000";
        // The command's answers: each message's signature, in a file
        // named by the message's SHA-256.
        let answers = p.config.join("answers");
        make_dir(&answers, 0o700).unwrap();
        let prehash = Blake2b512::digest(&file);
        let first = key.key.sign(&prehash).to_bytes();
        let mut global = first.to_vec();
        global.extend_from_slice(trusted.as_bytes());
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        for m in [&prehash[..], &global[..]] {
            let sig = key.key.sign(m).to_bytes();
            fs::write(answers.join(hex(&crate::audit::sha256(m))), hex(&sig)).unwrap();
        }
        let config = p.config.join("signing.toml");
        let cmd = format!(
            "test \"$1\" = {id} && cat {}/$(sha256sum | cut -c1-64) 2>/dev/null",
            answers.display()
        );
        let doc = Toml {
            top: module::Table::from([("signer".to_string(), Value::Str(cmd))]),
            ..Toml::default()
        };
        fs::write(&config, doc.encode()).unwrap();
        let signer = Signer::of(&p, &id, |_| Err("no passphrase is asked".into())).unwrap();
        assert!(matches!(signer, Signer::Command { .. }));
        let sig = signer.minisig(&key.public(), &file, trusted).unwrap();
        assert_eq!(sig, signed(&key, &file, "numpy", 1000));
        assert!(p.load(1000).unwrap().verify(&file, &sig).is_ok());
        assert!(
            signer.minisig(&key.public(), b"other", trusted).is_err(),
            "no answer"
        );
        let other = generate(&p, Purpose::Modules, "ops", None, PASS, 1000, LOW).unwrap();
        let wrong = Signer::of(&p, &other.public().id, pass).unwrap();
        let e = wrong.minisig(&other.public(), &file, trusted).unwrap_err();
        assert!(e.contains("failed"), "{e}");
        fs::remove_dir_all(p.trust.parent().unwrap()).unwrap();
    }
}
