//! An image saved in a file, as `docker save` or an OCI layout in a tar
//! archive (design D4 of `add-images`). What it says of itself is believed
//! only where a digest it was asked by covers it, and the file is opened
//! once: what was shown is what is used, or nothing is.

use super::layers::{LIMITS, Tree};
use super::tar::{Archive, Kind};
use crate::shown;
use flate2::read::MultiGzDecoder;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::os::unix::fs::FileExt;
use std::path::Path;

/// Most bytes of a saved image's file.
pub(super) const FILE_MAX: u64 = 1 << 30;
/// Most entries in it: a few for each layer.
const ENTRIES_MAX: usize = 4096;
/// Most bytes of an index, a manifest or a configuration.
pub(super) const JSON_MAX: u64 = 4 << 20;
/// Most indexes on the way to a manifest: the file's, and one of an image
/// for several architectures.
pub(super) const INDEXES_MAX: usize = 3;

/// A SHA-256, as images name what they hold.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sum(pub [u8; 32]);

impl Sum {
    pub(super) fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let bad = || format!("no SHA-256 digest: {}", start(text));
        let hex = text.strip_prefix("sha256:").ok_or_else(bad)?;
        let digits = |b: &u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if hex.len() != 64 || !hex.bytes().all(|b| digits(&b)) {
            return Err(bad());
        }
        let mut sum = [0; 32];
        for (byte, two) in sum.iter_mut().zip(hex.as_bytes().chunks(2)) {
            let digit = |b: u8| (b as char).to_digit(16).unwrap_or(0) as u8;
            *byte = digit(two[0]) << 4 | digit(two[1]);
        }
        Ok(Self(sum))
    }
}

impl std::fmt::Display for Sum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("sha256:")?;
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

/// What an index or a manifest says of another part of the image.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Part {
    #[serde(default)]
    pub media_type: String,
    pub digest: String,
    pub size: u64,
    platform: Option<Platform>,
}

#[derive(Deserialize)]
struct Platform {
    architecture: String,
    os: String,
}

/// An index has `manifests`; a manifest `config` and `layers`.
#[derive(Deserialize)]
pub(super) struct Document {
    manifests: Option<Vec<Part>>,
    config: Option<Part>,
    #[serde(default)]
    layers: Vec<Part>,
}

/// What a document of an image is.
pub(super) enum Holds {
    /// An index: its parts.
    Images(Vec<Part>),
    /// A manifest: its configuration and layers.
    Image(Part, Vec<Part>),
}

impl Document {
    /// `digest` is its own.
    pub fn holds(self, digest: Sum) -> Result<Holds, String> {
        match (self.config, self.manifests) {
            (Some(config), None) => Ok(Holds::Image(config, self.layers)),
            (None, Some(manifests)) => Ok(Holds::Images(manifests)),
            // One digest for two images, as two readers see it.
            _ => Err(format!("{digest}: is no manifest and no index")),
        }
    }
}

/// The one of an index's `parts` for `arch`. `others`: what those looked at
/// so far are for.
pub(super) fn for_arch(
    parts: Vec<Part>,
    arch: &str,
    others: &mut Vec<String>,
) -> Result<Part, String> {
    // An index without a part for `arch` has none.
    let fits = |p: &Part| {
        let of = p.platform.as_ref();
        of.is_none_or(|of| of.os == "linux" && of.architecture == arch)
    };
    others.extend((parts.iter()).filter_map(|p| Some(p.platform.as_ref()?.name())));
    let part = parts.into_iter().find(fits);
    part.ok_or_else(|| no_variant(arch, others))
}

/// One image in the `manifest.json` of a `docker save` older than layouts.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Old {
    config: String,
    layers: Vec<String>,
}

/// What an image's configuration says.
#[derive(Debug, Deserialize)]
pub struct Config {
    architecture: String,
    os: String,
    #[serde(default)]
    pub config: Start,
    rootfs: Rootfs,
}

#[derive(Debug, Deserialize)]
struct Rootfs {
    diff_ids: Vec<String>,
}

/// How the image wants its program started, and what of that no cell gets.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Start {
    pub entrypoint: Option<Vec<String>>,
    pub cmd: Option<Vec<String>>,
    pub env: Option<Vec<String>>,
    pub working_dir: Option<String>,
    pub user: Option<String>,
    #[serde(skip_serializing)]
    pub exposed_ports: Option<HashMap<String, serde::de::IgnoredAny>>,
    #[serde(skip_serializing)]
    pub volumes: Option<HashMap<String, serde::de::IgnoredAny>>,
    #[serde(skip_serializing)]
    pub healthcheck: Option<serde::de::IgnoredAny>,
}

/// A layer: where it is in the file, and the digests it must have.
#[derive(Debug, Deserialize, Serialize)]
pub struct Layer {
    at: Span,
    gzip: bool,
    /// Of its bytes in the file, where the image gives it.
    packed: Option<Sum>,
    unpacked: Sum,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
struct Span {
    start: u64,
    len: u64,
}

/// A saved image whose configuration was read and has its digest. Its layers
/// were not read yet.
#[derive(Debug)]
pub struct Saved {
    pub file: File,
    /// The digest of its manifest, or of its configuration in a file without
    /// one, which covers the layers as well.
    pub digest: Sum,
    pub config: Config,
    pub layers: Vec<Layer>,
}

/// The files of an image's archive.
pub(super) struct Names<'a> {
    file: &'a File,
    at: HashMap<Vec<u8>, Span>,
}

impl Saved {
    /// The image for `arch` (as images call it: `amd64`, `arm64`) in `path`.
    pub fn open(path: &Path, arch: &str) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("cannot be read: {e}"))?;
        let names = Names::read(&file)?;
        let image = match names.at.contains_key(&b"index.json"[..]) {
            true => names.layout(arch)?,
            false => names.old(arch)?,
        };
        let (digest, config, layers) = image;
        Ok(Self {
            file,
            digest,
            config,
            layers,
        })
    }

    /// Bytes its layers take in the file, one number for each.
    pub fn sizes(&self) -> impl ExactSizeIterator<Item = u64> {
        self.layers.iter().map(|l| l.at.len)
    }
}

/// The files of the image whose `layers` are in `file`: each is read, and
/// refused if it is not the one its digest names. For the process of
/// [`super::reader`] alone.
pub fn tree(file: &File, layers: &[Layer]) -> Result<Tree, String> {
    let mut tree = Tree::new(LIMITS);
    for (i, layer) in layers.iter().enumerate() {
        let other = || format!("layer {}: is not what its digest names", i + 1);
        let span = layer.at;
        let mut packed = Hashed::new(At { file, span });
        let unpacked = match layer.gzip {
            true => {
                let mut plain = Hashed::new(MultiGzDecoder::new(BufReader::new(&mut packed)));
                tree.add(&mut plain)?;
                plain.sum()
            }
            false => {
                let mut plain = Hashed::new(&mut packed);
                tree.add(&mut plain)?;
                plain.sum()
            }
        };
        if unpacked != layer.unpacked || layer.packed.is_some_and(|p| p != packed.sum()) {
            return Err(other());
        }
    }
    Ok(tree)
}

type Found = (Sum, Config, Vec<Layer>);

impl<'a> Names<'a> {
    fn read(file: &'a File) -> Result<Self, String> {
        let mut magic = [0; 2];
        if file.read_at(&mut magic, 0).is_ok_and(|n| n == 2) && magic == [0x1f, 0x8b] {
            return Err("is compressed: unpack it with `gunzip` first".into());
        }
        let mut left = FILE_MAX;
        let whole = Span {
            start: 0,
            len: u64::MAX,
        };
        let from = BufReader::with_capacity(1 << 16, At { file, span: whole });
        let mut archive = Archive::new(from, &mut left);
        let mut at = HashMap::new();
        for _ in 0..ENTRIES_MAX {
            let Some(entry) = archive.next()? else {
                return Ok(Self { file, at });
            };
            let span = Span {
                start: FILE_MAX - archive.left(),
                len: entry.size,
            };
            archive.skip(entry.size)?;
            let name = entry.path.strip_prefix(b"./").unwrap_or(&entry.path);
            if entry.kind == Kind::Symlink && name.ends_with(b"/layer.tar") {
                return Err(format!(
                    "{} is a link to a layer of its own, as `docker save` wrote before Docker 25: \
                     save it with a newer one",
                    shown(name)
                ));
            }
            if entry.kind == Kind::File && at.insert(name.to_vec(), span).is_some() {
                return Err(format!("holds two files {}", shown(name)));
            }
        }
        Err(format!("holds more than {ENTRIES_MAX} files"))
    }

    fn span(&self, name: &str) -> Result<Span, String> {
        let span = self.at.get(name.as_bytes()).copied();
        span.ok_or_else(|| format!("is no saved image, or not a whole one: no {}", start(name)))
    }

    /// The bytes of a document, whatever they are.
    fn bytes(&self, name: &str) -> Result<Vec<u8>, String> {
        let span = self.span(name)?;
        if span.len > JSON_MAX {
            return Err(format!("{}: {} bytes are too many", start(name), span.len));
        }
        let mut bytes = vec![0; span.len as usize];
        let read = self.file.read_exact_at(&mut bytes, span.start);
        read.map_err(|e| format!("cannot be read: {e}"))?;
        Ok(bytes)
    }

    /// Where the part `digest` is.
    pub(super) fn blob(digest: Sum) -> String {
        digest.to_string().replacen("sha256:", "blobs/sha256/", 1)
    }

    /// The part a descriptor names, if it is what the digest says.
    fn part<T: DeserializeOwned>(&self, part: &Part) -> Result<(Sum, T), String> {
        let digest = Sum::parse(&part.digest)?;
        let bytes = self.bytes(&Self::blob(digest))?;
        if Sum::of(&bytes) != digest || bytes.len() as u64 != part.size {
            return Err(format!("{digest}: is not what its digest names"));
        }
        Ok((digest, json(&digest.to_string(), &bytes)?))
    }

    /// The image of an OCI layout.
    fn layout(&self, arch: &str) -> Result<Found, String> {
        let index: Document = json("index.json", &self.bytes("index.json")?)?;
        let mut parts = index.manifests.unwrap_or_default();
        if parts.len() != 1 {
            return Err(format!("holds {} images: save one alone", parts.len()));
        }
        let mut others = Vec::new();
        for _ in 0..INDEXES_MAX {
            let part = for_arch(parts, arch, &mut others)?;
            let (digest, document): (_, Document) = self.part(&part)?;
            let (config, layers) = match document.holds(digest)? {
                Holds::Image(config, layers) => (config, layers),
                Holds::Images(manifests) => {
                    parts = manifests;
                    continue;
                }
            };
            let (_, config): (_, Config) = self.part(&config)?;
            let layers = layers.iter().map(|l| {
                let packed = Sum::parse(&l.digest)?;
                let at = self.span(&Self::blob(packed))?;
                if at.len != l.size {
                    return Err(format!("{packed}: is not what its digest names"));
                }
                Ok((at, gzip(&l.media_type)?, Some(packed)))
            });
            let layers = config.layers(arch, layers.collect::<Result<_, String>>()?)?;
            return Ok((digest, config, layers));
        }
        Err("has an index in an index in an index".into())
    }

    /// The image of a `docker save` without a layout. The configuration's
    /// name is its digest, and it has the layers'.
    fn old(&self, arch: &str) -> Result<Found, String> {
        let mut images: Vec<Old> = json("manifest.json", &self.bytes("manifest.json")?)?;
        let (Some(image), true) = (images.pop(), images.is_empty()) else {
            return Err("holds no image, or several: save one alone".into());
        };
        let name = image.config.strip_suffix(".json").unwrap_or(&image.config);
        let name = name.strip_prefix("blobs/sha256/").unwrap_or(name);
        let digest = Sum::parse(&format!("sha256:{name}"))?;
        let bytes = self.bytes(&image.config)?;
        if Sum::of(&bytes) != digest {
            return Err(format!("{digest}: is not what its digest names"));
        }
        let config: Config = json(&digest.to_string(), &bytes)?;
        let layers = image.layers.iter().map(|name| {
            let at = self.span(name)?;
            let mut magic = [0; 2];
            let read = self.file.read_at(&mut magic, at.start);
            read.map_err(|e| format!("cannot be read: {e}"))?;
            Ok((at, magic == [0x1f, 0x8b], None))
        });
        let layers = config.layers(arch, layers.collect::<Result<_, String>>()?)?;
        Ok((digest, config, layers))
    }
}

impl Platform {
    fn name(&self) -> String {
        start(&format!("{}/{}", self.os, self.architecture))
    }
}

impl Config {
    /// The layers with the digests this configuration gives them unpacked.
    fn layers(
        &self,
        arch: &str,
        found: Vec<(Span, bool, Option<Sum>)>,
    ) -> Result<Vec<Layer>, String> {
        if self.os != "linux" || self.architecture != arch {
            let of = start(&format!("{}/{}", self.os, self.architecture));
            return Err(no_variant(arch, &[of]));
        }
        let (n, most) = (found.len(), LIMITS.layers);
        if n > most as usize {
            return Err(format!("the image has more than {most} layers"));
        }
        // The same bytes can be several layers.
        if found.iter().map(|(at, ..)| at.len).sum::<u64>() > FILE_MAX {
            return Err("the image's layers are too large".into());
        }
        if self.rootfs.diff_ids.len() != n {
            let ids = self.rootfs.diff_ids.len();
            return Err(format!("has {n} layers and digests of {ids}"));
        }
        let ids = self.rootfs.diff_ids.iter();
        let layers = found.into_iter().zip(ids).map(|((at, gzip, packed), id)| {
            Ok(Layer {
                at,
                gzip,
                packed,
                unpacked: Sum::parse(id)?,
            })
        });
        layers.collect()
    }
}

fn no_variant(arch: &str, others: &[String]) -> String {
    let others = match others {
        [] => "none".into(),
        some => some[..some.len().min(16)].join(", "),
    };
    format!("has no variant for linux/{arch}, only {others}")
}

/// Whether a layer of this media type is compressed.
pub(super) fn gzip(media_type: &str) -> Result<bool, String> {
    match media_type {
        "application/vnd.oci.image.layer.v1.tar"
        | "application/vnd.docker.image.rootfs.diff.tar" => Ok(false),
        "application/vnd.oci.image.layer.v1.tar+gzip"
        | "application/vnd.docker.image.rootfs.diff.tar.gzip" => Ok(true),
        _ => Err(format!(
            "has a layer of a kind not read: {}",
            start(media_type)
        )),
    }
}

pub(super) fn json<T: DeserializeOwned>(name: &str, bytes: &[u8]) -> Result<T, String> {
    // Its error quotes what it read.
    serde_json::from_slice(bytes).map_err(|e| format!("{}: {}", start(name), start(&e.to_string())))
}

/// The first characters of a stranger's text, for an error.
pub(super) fn start(text: &str) -> String {
    shown(text.chars().take(120).collect::<String>().as_bytes())
}

/// A part of the file, read from its start.
#[derive(Debug)]
struct At<'a> {
    file: &'a File,
    span: Span,
}

impl Read for At<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = self.span.len.min(buf.len() as u64) as usize;
        let n = self.file.read_at(&mut buf[..len], self.span.start)?;
        self.span.start += n as u64;
        self.span.len -= n as u64;
        Ok(n)
    }
}

/// A reader that hashes what is read through it.
pub(super) struct Hashed<R> {
    from: R,
    hash: Sha256,
}

impl<R: Read> Hashed<R> {
    pub(super) fn new(from: R) -> Self {
        Self {
            from,
            hash: Sha256::new(),
        }
    }

    pub(super) fn sum(self) -> Sum {
        Sum(self.hash.finalize().into())
    }
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(buf)?;
        self.hash.update(&buf[..n]);
        Ok(n)
    }
}
