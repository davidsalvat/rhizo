//! An image from a registry (design D4 of `add-images`), over the OCI's
//! distribution protocol: kept as a saved image, which is then read as any
//! other. What a registry sends is used only by the digest it was asked by.

use super::name::{At, Name};
use super::saved::{
    Document, FILE_MAX, Hashed, Holds, INDEXES_MAX, JSON_MAX, Names, Part, Sum, for_arch, gzip,
    json, start,
};
use super::{layers::LIMITS, tar};
use crate::proxy::{origin, resolve};
use serde::Deserialize;
use std::collections::HashSet;
use std::io::{self, Read, Write};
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
/// How long a document may take, and a layer.
const DOCUMENT: Duration = Duration::from_secs(60);
const LAYER: Duration = Duration::from_secs(1800);

/// The repository of an image, and the token it gave.
pub struct Registry<'a> {
    agent: ureq::Agent,
    name: &'a Name,
    base: String,
    token: Option<String>,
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

impl<'a> Registry<'a> {
    pub fn new(agent: ureq::Agent, name: &'a Name) -> Self {
        Self {
            agent,
            name,
            base: format!("https://{}", name.host()),
            token: None,
        }
    }

    /// The image of its name for `arch`, its layers not fetched yet.
    pub fn find(&mut self, arch: &str) -> Result<Found, String> {
        let (tag, mut digest) = match &self.name.at {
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

    /// Writes `found` to `out` as a saved image, fetching its layers.
    pub fn save(&mut self, found: &Found, out: &mut impl Write) -> Result<(), String> {
        let full = |e: io::Error| format!("cannot be kept: {e}");
        let (digest, first) = &found.documents[0];
        let index = serde_json::json!({
            "schemaVersion": 2,
            "manifests": [{"digest": digest.to_string(), "size": first.len()}],
        });
        let index = index.to_string();
        let documents = found.documents.iter();
        let documents = documents.map(|(sum, bytes)| (Names::blob(*sum), &bytes[..]));
        for (name, bytes) in [("index.json".into(), index.as_bytes())]
            .into_iter()
            .chain(documents)
        {
            entry(out, &name, bytes.len() as u64, &mut &*bytes).map_err(full)?;
        }
        for &(sum, size) in &found.blobs {
            let body = self.get(&format!("blobs/{sum}"), "*/*", LAYER)?;
            let mut from = Hashed::new(body.into_body().into_reader());
            entry(out, &Names::blob(sum), size, &mut from).map_err(|e| format!("{sum}: {e}"))?;
            // One byte more is another blob.
            let more = from.read(&mut [0]).map_err(|e| format!("{sum}: {e}"))?;
            if more > 0 || from.sum() != sum {
                return Err(format!("{sum}: is not what its digest names"));
            }
        }
        out.write_all(&[0; 2 * tar::BLOCK]).map_err(full)
    }

    /// `what` of the repository, with a token if it asks for one.
    fn get(&mut self, what: &str, accept: &str, limit: Duration) -> Result<Response<Body>, String> {
        let url = format!("{}/v2/{}/{what}", self.base, self.name.path);
        for asked in [false, true] {
            let (response, own) = self.follow(&url, accept, limit)?;
            match response.status().as_u16() {
                200 => return Ok(response),
                401 if own && !asked => {
                    let wants = response.headers().get("www-authenticate");
                    let wants = wants.and_then(|w| w.to_str().ok()).unwrap_or_default();
                    self.token = Some(self.ask(wants)?);
                }
                401 | 403 => return Err("is not there, or not for everybody".into()),
                404 => return Err("is not there".into()),
                429 => return Err("its registry answers no more for now: too many pulls".into()),
                status => return Err(format!("its registry answered {status}")),
            }
        }
        unreachable!("the second answer returns")
    }

    /// GETs `url`, sent on to other hosts if the registry says so; whether it
    /// was the registry that answered. The token goes to the registry alone.
    fn follow(
        &self,
        url: &str,
        accept: &str,
        limit: Duration,
    ) -> Result<(Response<Body>, bool), String> {
        let home = origin(&self.base);
        let mut at = url.to_string();
        for _ in 0..=HOPS_MAX {
            // The rest of an address may hold a secret of that host's.
            let host = origin(&at).ok_or("was sent on to what is no https:// address")?;
            let own = Some(&host) == home.as_ref();
            let mut request = self.agent.get(&at).header("Accept", accept);
            if let Some(token) = self.token.as_ref().filter(|_| own) {
                request = request.header("Authorization", format!("Bearer {token}"));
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

    /// A token to pull with, of the service that `wants` names, which is told
    /// no secret and not followed elsewhere.
    fn ask(&self, wants: &str) -> Result<String, String> {
        let wants = wants
            .get(..7)
            .filter(|w| w.eq_ignore_ascii_case("bearer "))
            .and(wants.get(7..));
        let wants = wants.ok_or("is not for everybody")?;
        let realm = value(wants, "realm").unwrap_or_default();
        let host = origin(realm).ok_or("its token service has no https:// address")?;
        let mut request = self.agent.get(realm);
        if let Some(service) = value(wants, "service") {
            request = request.query("service", service);
        }
        let request = request.query("scope", format!("repository:{}:pull", self.name.path));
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
        token.filter(fits).ok_or_else(|| "got no token".into())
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

/// Adds a file of `size` bytes of `from` to the archive `out`.
fn entry(out: &mut impl Write, name: &str, size: u64, from: &mut impl Read) -> io::Result<()> {
    out.write_all(&tar::header(name, size))?;
    if io::copy(&mut from.take(size), out)? < size {
        return Err(io::Error::other("ended early"));
    }
    let end = size.next_multiple_of(tar::BLOCK as u64) - size;
    out.write_all(&[0; tar::BLOCK][..end as usize])
}
