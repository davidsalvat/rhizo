//! An image from a registry (design D4 of `add-images`), over the OCI's
//! distribution protocol: kept as a saved image, which is then read as any
//! other. What a registry sends is used only by the digest it was asked by.

use super::login::Credential;
use super::name::{At, host};
use super::saved::{
    Document, FILE_MAX, Hashed, Holds, INDEXES_MAX, JSON_MAX, Names, Part, Sum, for_arch, gzip,
    json, start,
};
use super::{layers::LIMITS, tar};
use crate::proxy::{origin, resolve};
use serde::Deserialize;
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread;
use std::time::Duration;
use ureq::Body;
use ureq::http::Response;

/// What a manifest may be sent as.
const DOCUMENTS: &str = "application/vnd.oci.image.index.v1+json, \
     application/vnd.oci.image.manifest.v1+json, \
     application/vnd.docker.distribution.manifest.list.v2+json, \
     application/vnd.docker.distribution.manifest.v2+json";
/// Hosts one request may be sent on to.
const HOPS_MAX: usize = 5;
/// Layers fetched at once.
pub const AT_ONCE: usize = 6;
/// How long a document may take, and a layer.
const DOCUMENT: Duration = Duration::from_secs(60);
const LAYER: Duration = Duration::from_secs(1800);

/// A repository, and what its registry takes.
#[derive(Clone)]
pub struct Registry {
    agent: ureq::Agent,
    path: String,
    base: String,
    /// What it was given for, by the operator.
    login: Option<Credential>,
    /// The `Authorization` of the requests to it: its token or, if it has no
    /// token service, the login.
    authorization: Arc<Mutex<Option<String>>>,
}

/// An image whose documents were read and have their digests.
pub struct Found {
    /// What its name stands for: an index or a manifest.
    pub digest: Sum,
    documents: Vec<(Sum, Vec<u8>)>,
    /// Each once, the configuration among them.
    blobs: Vec<(Sum, u64)>,
}

/// What a token service answers.
#[derive(Deserialize)]
struct Token {
    token: Option<String>,
    access_token: Option<String>,
}

impl Found {
    /// Bytes it takes to fetch.
    pub fn size(&self) -> u64 {
        self.blobs.iter().map(|b| b.1).sum()
    }
}

impl Registry {
    pub fn new(agent: ureq::Agent, registry: &str, path: &str, login: Option<Credential>) -> Self {
        Self {
            agent,
            path: path.into(),
            base: format!("https://{}", host(registry)),
            login,
            authorization: Arc::default(),
        }
    }

    /// Whether it takes the login.
    pub fn check(&self) -> Result<(), String> {
        self.fetch("/v2/", "*/*", DOCUMENT)?;
        match self.given() {
            Some(_) => Ok(()),
            None => Err("answers everybody: it needs no login".into()),
        }
    }

    /// The image `at` for `arch`, its layers not fetched yet.
    pub fn find(&self, at: &At, arch: &str) -> Result<Found, String> {
        let (tag, mut digest) = match at {
            At::Tag(tag) => (tag.clone(), None),
            At::Digest(digest) => (digest.to_string(), Some(*digest)),
        };
        let (mut at, mut others, mut documents) = (tag, Vec::new(), Vec::new());
        for _ in 0..INDEXES_MAX {
            let what = format!("manifests/{at}");
            let bytes = self.get(&what, DOCUMENTS, DOCUMENT)?;
            let bytes = read(bytes, JSON_MAX, &at)?;
            let sum = Sum::of(&bytes);
            if digest.is_some_and(|d| d != sum) {
                return Err(format!("{at}: is not what its digest names"));
            }
            let document: Document = json(&sum.to_string(), &bytes)?;
            documents.push((sum, bytes));
            match document.holds(sum)? {
                Holds::Images(parts) => {
                    let part = for_arch(parts, arch, &mut others)?;
                    let next = Sum::parse(&part.digest)?;
                    (at, digest) = (next.to_string(), Some(next));
                }
                Holds::Image(config, layers) => {
                    return Ok(Found {
                        digest: documents[0].0,
                        documents,
                        blobs: blobs(&config, &layers)?,
                    });
                }
            }
        }
        Err("has an index in an index in an index".into())
    }

    /// Writes `found` to `out`, which is empty, as a saved image, fetching
    /// [`AT_ONCE`] of its layers at a time. Each has its place in the file from
    /// the start, so none is held in memory.
    pub fn save(&self, found: &Found, out: &File) -> Result<(), String> {
        let full = |e: io::Error| format!("cannot be kept: {e}");
        let (digest, first) = &found.documents[0];
        let index = serde_json::json!({
            "schemaVersion": 2,
            "manifests": [{"digest": digest.to_string(), "size": first.len()}],
        });
        let index = index.to_string();
        let documents = found.documents.iter();
        let documents = documents.map(|(sum, bytes)| (Names::blob(*sum), &bytes[..]));
        let mut head = Vec::new();
        for (name, bytes) in [("index.json".into(), index.as_bytes())]
            .into_iter()
            .chain(documents)
        {
            head.extend(tar::header(&name, bytes.len() as u64));
            head.extend(bytes);
            head.resize(head.len().next_multiple_of(tar::BLOCK), 0);
        }
        out.write_all_at(&head, 0).map_err(full)?;
        let mut at = head.len() as u64;
        let mut left = Vec::new();
        for &(sum, size) in &found.blobs {
            let header = tar::header(&Names::blob(sum), size);
            out.write_all_at(&header, at).map_err(full)?;
            at += tar::BLOCK as u64;
            left.push((sum, size, at));
            at += size.next_multiple_of(tar::BLOCK as u64);
        }
        // What is not written is zeros, as the ends of the files and of the
        // archive are to be.
        out.set_len(at + 2 * tar::BLOCK as u64).map_err(full)?;
        // Whoever fetches ends once this is gone, so after the first failure.
        // None is waited for: a host may say nothing for long.
        let file = Arc::new(out.try_clone().map_err(full)?);
        let left = Arc::new(Mutex::new(left.into_iter()));
        let (tell, told) = mpsc::channel();
        for _ in 0..AT_ONCE.min(found.blobs.len()) {
            let (registry, left, tell) = (self.clone(), Arc::clone(&left), tell.clone());
            let file = Arc::downgrade(&file);
            thread::spawn(move || {
                let next = || left.lock().expect("no holder panics").next();
                while let Some(blob) = next()
                    && tell.send(registry.blob(blob, &file)).is_ok()
                {}
            });
        }
        drop(tell);
        for _ in &found.blobs {
            told.recv().map_err(|_| "a layer was not fetched")??;
        }
        Ok(())
    }

    /// Fetches the blob of digest `sum` and `size` bytes to `file` from `at`
    /// on, while there is a `file`.
    fn blob(&self, (sum, size, at): (Sum, u64, u64), file: &Weak<File>) -> Result<(), String> {
        let failed = |e: io::Error| format!("{sum}: {e}");
        let body = self.get(&format!("blobs/{sum}"), "*/*", LAYER)?;
        let mut from = Hashed::new(body.into_body().into_reader());
        let mut to = Place { file, at };
        if io::copy(&mut (&mut from).take(size), &mut to).map_err(failed)? < size {
            return Err(format!("{sum}: ended early"));
        }
        // One byte more is another blob.
        let more = from.read(&mut [0]).map_err(failed)?;
        match more == 0 && from.sum() == sum {
            true => Ok(()),
            false => Err(format!("{sum}: is not what its digest names")),
        }
    }

    /// `what` of the repository.
    fn get(&self, what: &str, accept: &str, limit: Duration) -> Result<Response<Body>, String> {
        self.fetch(&format!("/v2/{}/{what}", self.path), accept, limit)
    }

    /// The `Authorization` there is now.
    fn given(&self) -> Option<String> {
        self.authorization.lock().expect("no holder panics").clone()
    }

    /// `path` of the registry, with a token or the login if it asks for one.
    fn fetch(&self, path: &str, accept: &str, limit: Duration) -> Result<Response<Body>, String> {
        let url = format!("{}{path}", self.base);
        for asked in [false, true] {
            let given = self.given();
            let (response, own) = self.follow(&url, accept, limit, given.as_ref())?;
            match response.status().as_u16() {
                200 => return Ok(response),
                401 if own && !asked => {
                    let wants = response.headers().get("www-authenticate");
                    let wants = wants.and_then(|w| w.to_str().ok()).unwrap_or_default();
                    // Asked for once: of several requests that it is too old
                    // for, the first renews it.
                    let mut now = self.authorization.lock().expect("no holder panics");
                    if *now == given {
                        *now = Some(self.ask(wants)?);
                    }
                }
                401 | 403 if self.login.is_some() => {
                    return Err("is not there, or not for this login".into());
                }
                401 | 403 => {
                    let why = "is not there, or not for everybody: `rhizo registry login`";
                    return Err(why.into());
                }
                404 => return Err("is not there".into()),
                429 => return Err("its registry answers no more for now: too many pulls".into()),
                status => return Err(format!("its registry answered {status}")),
            }
        }
        unreachable!("the second answer returns")
    }

    /// GETs `url`, sent on to other hosts if the registry says so; whether it
    /// was the registry that answered. What the registry takes goes to it
    /// alone.
    fn follow(
        &self,
        url: &str,
        accept: &str,
        limit: Duration,
        given: Option<&String>,
    ) -> Result<(Response<Body>, bool), String> {
        let home = origin(&self.base);
        let mut at = url.to_string();
        for _ in 0..=HOPS_MAX {
            // The rest of an address may hold a secret of that host's.
            let host = origin(&at).ok_or("was sent on to what is no https:// address")?;
            let own = Some(&host) == home.as_ref();
            let mut request = self.agent.get(&at).header("Accept", accept);
            if let Some(value) = given.filter(|_| own) {
                request = request.header("Authorization", value);
            }
            let request = request.config().timeout_global(Some(limit)).build();
            let response = request.call().map_err(|e| failed(&host, &e))?;
            if !(300..400).contains(&response.status().as_u16()) {
                return Ok((response, own));
            }
            let next = response.headers().get("location");
            let next = next.and_then(|l| l.to_str().ok());
            at = resolve(&at, next.ok_or("was sent on to nowhere")?);
        }
        Err("was sent on too often".into())
    }

    /// What the registry takes, which says that it `wants` it: the login, or a
    /// token of the service it names. That is told the login, if there is one,
    /// and not followed elsewhere.
    fn ask(&self, wants: &str) -> Result<String, String> {
        let basic = self.login.as_ref().map(Credential::basic);
        let (scheme, wants) = wants.split_once(' ').unwrap_or((wants, ""));
        if scheme.eq_ignore_ascii_case("basic") {
            return basic.ok_or_else(|| "is not for everybody: `rhizo registry login`".into());
        }
        if !scheme.eq_ignore_ascii_case("bearer") {
            return Err("is not for everybody".into());
        }
        let realm = value(wants, "realm").unwrap_or_default();
        let host = origin(realm).ok_or("its token service has no https:// address")?;
        let mut request = self.agent.get(realm);
        if let Some(service) = value(wants, "service") {
            request = request.query("service", service);
        }
        if !self.path.is_empty() {
            request = request.query("scope", format!("repository:{}:pull", self.path));
        }
        if let Some(basic) = basic {
            request = request.header("Authorization", basic);
        }
        let request = request.config().timeout_global(Some(DOCUMENT)).build();
        let response = request.call().map_err(|e| failed(&host, &e))?;
        if response.status() != 200 {
            let status = response.status().as_u16();
            return Err(format!("its token service answered {status}"));
        }
        let bytes = read(response, JSON_MAX, "a token")?;
        // What it holds is no text for an error.
        let token: Token = serde_json::from_slice(&bytes).map_err(|_| "got no token")?;
        let token = token.token.or(token.access_token);
        let fits = |t: &String| !t.is_empty() && t.bytes().all(|b| b.is_ascii_graphic());
        let token = token.filter(fits).ok_or("got no token")?;
        Ok(format!("Bearer {token}"))
    }
}

/// Why `host` did not answer. `ureq` may quote an address, which it is not to.
fn failed(host: &str, e: &ureq::Error) -> String {
    let why = match e {
        ureq::Error::BadUri(_) | ureq::Error::Http(_) => "no address it can be asked by".into(),
        e => start(&e.to_string()),
    };
    format!("{}: {why}", start(host))
}

/// What `name` is among the `key="value"` of a header.
fn value<'a>(mut from: &'a str, name: &str) -> Option<&'a str> {
    loop {
        let (key, rest) = from.split_once("=\"")?;
        let (value, rest) = rest.split_once('"')?;
        if key.trim_matches([',', ' ']).eq_ignore_ascii_case(name) {
            return Some(value);
        }
        from = rest;
    }
}

/// The body of `response`, of at most `most` bytes.
fn read(response: Response<Body>, most: u64, what: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut from = response.into_body().into_reader().take(most + 1);
    let got = from.read_to_end(&mut bytes);
    got.map_err(|e| format!("{}: {e}", start(what)))?;
    if bytes.len() as u64 > most {
        return Err(format!("{}: over {most} bytes are too many", start(what)));
    }
    Ok(bytes)
}

/// The parts to fetch, each once, if a saved image may hold them.
fn blobs(config: &Part, layers: &[Part]) -> Result<Vec<(Sum, u64)>, String> {
    if config.size > JSON_MAX {
        return Err("its configuration is too large".into());
    }
    if layers.len() > LIMITS.layers as usize {
        return Err(format!("the image has more than {} layers", LIMITS.layers));
    }
    let (mut seen, mut blobs) = (HashSet::new(), Vec::new());
    for part in std::iter::once(config).chain(layers) {
        let sum = Sum::parse(&part.digest)?;
        if seen.insert(sum) {
            blobs.push((sum, part.size));
        }
    }
    layers
        .iter()
        .try_for_each(|l| gzip(&l.media_type).map(drop))?;
    // With room for the rest of the file.
    let all = blobs.iter().try_fold(0u64, |all, b| all.checked_add(b.1));
    match all.is_some_and(|all| all <= FILE_MAX - (32 << 20)) {
        true => Ok(blobs),
        false => Err("the image's layers are too large".into()),
    }
}

/// Where in a file the next bytes go.
struct Place<'a> {
    file: &'a Weak<File>,
    at: u64,
}

impl Write for Place<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let file = self.file.upgrade();
        let file = file.ok_or_else(|| io::Error::other("another layer failed"))?;
        file.write_all_at(bytes, self.at)?;
        self.at += bytes.len() as u64;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
