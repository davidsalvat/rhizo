//! Task 2.2 of `add-images`: images saved in a file, made by the tests.

use super::saved::{Saved, tree};
use super::tests::{file, link, raw, shown};
use flate2::{Compression, write::GzEncoder};
use proptest::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

pub(super) const OCI: &str = "application/vnd.oci.image.layer.v1.tar";

fn sum(bytes: &[u8]) -> String {
    let hex = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    format!("sha256:{hex}")
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = GzEncoder::new(Vec::new(), Compression::fast());
    out.write_all(bytes).unwrap();
    out.finish().unwrap()
}

pub(super) fn tar(entries: &[Vec<u8>]) -> Vec<u8> {
    [entries.concat(), vec![0; 1024]].concat()
}

/// The files of a layout, by name.
#[derive(Clone, Default)]
pub(crate) struct Layout(pub Vec<(String, Vec<u8>)>);

impl Layout {
    /// Adds a part and returns what names it.
    fn part(&mut self, media_type: &str, bytes: Vec<u8>) -> Value {
        let digest = sum(&bytes);
        let part = json!({"mediaType": media_type, "digest": digest, "size": bytes.len()});
        self.0
            .push((digest.replace("sha256:", "blobs/sha256/"), bytes));
        part
    }

    fn json(&mut self, value: &Value) -> Value {
        self.part("application/json", value.to_string().into_bytes())
    }

    /// Adds an image of `layers`, and returns what names its manifest.
    pub(crate) fn image(&mut self, arch: &str, layers: &[(&str, Vec<u8>)]) -> Value {
        self.image_saying(arch, layers, &json!({}))
    }

    /// [`Self::image`], whose configuration says `more` or something else.
    pub(super) fn image_saying(
        &mut self,
        arch: &str,
        layers: &[(&str, Vec<u8>)],
        more: &Value,
    ) -> Value {
        let ids: Vec<_> = layers.iter().map(|(_, l)| sum(l)).collect();
        let parts: Vec<_> = (layers.iter())
            .map(|(kind, l)| match kind.ends_with("gzip") {
                true => self.part(kind, gzip(l)),
                false => self.part(kind, l.clone()),
            })
            .collect();
        let mut config = config(arch, &ids);
        for (key, value) in more.as_object().into_iter().flatten() {
            config["config"][key] = value.clone();
        }
        let config = self.json(&config);
        self.json(&json!({"schemaVersion": 2, "config": config, "layers": parts}))
    }

    pub(crate) fn index(&mut self, parts: &[Value]) {
        let index = json!({"schemaVersion": 2, "manifests": parts});
        self.0
            .push(("index.json".into(), index.to_string().into_bytes()));
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        let entries = self
            .0
            .iter()
            .map(|(name, b)| raw(b'0', name.as_bytes(), b"", b));
        tar(&entries.collect::<Vec<_>>())
    }
}

fn config(arch: &str, ids: &[String]) -> Value {
    json!({
        "architecture": arch, "os": "linux", "created": "2026-12-01T00:00:00Z",
        "config": {"Cmd": ["python3"], "Env": ["PATH=/bin"], "User": "app", "Entrypoint": null,
            "ExposedPorts": {"80/tcp": {}}, "WorkingDir": "/srv"},
        "rootfs": {"type": "layers", "diff_ids": ids},
    })
}

pub(crate) fn layers() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (OCI, tar(&[file("etc/motd", "1"), link("bin", "usr/bin")])),
        (
            "application/vnd.oci.image.layer.v1.tar+gzip",
            tar(&[file("etc/motd", "2")]),
        ),
    ]
}

/// A layout of one image.
pub(crate) fn one() -> Layout {
    let mut layout = Layout::default();
    let image = layout.image("amd64", &layers());
    layout.index(&[image]);
    layout
}

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn saved(name: &str, bytes: &[u8]) -> Temp {
    let path = std::env::temp_dir().join(format!("rhizo-image-{name}-{}", std::process::id()));
    fs::write(&path, bytes).unwrap();
    Temp(path)
}

/// The files of the image in `bytes`, or why it is refused.
fn files(name: &str, bytes: &[u8]) -> Result<Vec<String>, String> {
    let file = saved(name, bytes);
    list(&Saved::open(&file.0, "amd64")?)
}

pub(super) fn list(image: &Saved) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    shown(tree(&image.file, &image.layers)?.root(), "", &mut out);
    Ok(out)
}

const FILES: [&str; 3] = ["bin->usr/bin", "etc/", "etc/motd=2"];

#[test]
fn a_layout_is_read() {
    let layout = one();
    let file = saved("layout", &layout.bytes());
    let image = Saved::open(&file.0, "amd64").unwrap();
    assert_eq!(list(&image).unwrap(), FILES);
    let manifest = &layout.0[layout.0.len() - 2].1;
    assert_eq!(image.digest.to_string(), sum(manifest));
    let sizes: Vec<_> = image.sizes().collect();
    assert_eq!(
        sizes,
        [layout.0[0].1.len() as u64, layout.0[1].1.len() as u64]
    );
    let start = &image.config.config;
    assert_eq!(start.cmd.as_deref(), Some(&["python3".to_string()][..]));
    assert_eq!(
        (&start.entrypoint, start.user.as_deref()),
        (&None, Some("app"))
    );
    assert_eq!(start.working_dir.as_deref(), Some("/srv"));
}

/// `docker save` before layouts: `manifest.json`, the configuration named by
/// its hash, plain layers.
#[test]
fn an_older_docker_save_is_read() {
    let layers: Vec<_> = layers().into_iter().map(|(_, l)| l).collect();
    let config = config("amd64", &[sum(&layers[0]), sum(&layers[1])]).to_string();
    let name = sum(config.as_bytes()).replace("sha256:", "") + ".json";
    let manifest =
        json!([{"Config": name, "RepoTags": ["a:b"], "Layers": ["1/layer.tar", "2/layer.tar"]}]);
    let old = |manifest: &Value, config: &str| {
        tar(&[
            file("1/layer.tar", str::from_utf8(&layers[0]).unwrap()),
            file("2/layer.tar", str::from_utf8(&layers[1]).unwrap()),
            file(&name, config),
            file("manifest.json", &manifest.to_string()),
        ])
    };
    assert_eq!(files("old", &old(&manifest, &config)).unwrap(), FILES);
    let other = files("old-config", &old(&manifest, &config.replace("app", "abc")));
    let digest = name.replace(".json", "");
    assert_eq!(
        other.unwrap_err(),
        format!("sha256:{digest}: is not what its digest names")
    );
    let two = json!([manifest[0], manifest[0]]);
    let error = "holds no image, or several: save one alone";
    assert_eq!(files("old-two", &old(&two, &config)).unwrap_err(), error);
    let mut swapped = manifest;
    swapped[0]["Layers"] = json!(["2/layer.tar", "1/layer.tar"]);
    let error = "layer 1: is not what its digest names";
    assert_eq!(
        files("old-swapped", &old(&swapped, &config)).unwrap_err(),
        error
    );
}

/// Spec `images`, "Another architecture".
#[test]
fn the_variant_of_the_kernel_is_chosen() {
    let mut layout = Layout::default();
    let mut parts = Vec::new();
    for (arch, os) in [("arm64", "linux"), ("amd64", "windows"), ("amd64", "linux")] {
        let mut part = layout.image(arch, &[(OCI, tar(&[file(os, arch)]))]);
        part["platform"] = json!({"architecture": arch, "os": os});
        parts.push(part);
    }
    let several = layout.json(&json!({"manifests": parts}));
    layout.index(&[several]);
    let file = saved("variants", &layout.bytes());
    let files = |arch| Saved::open(&file.0, arch).and_then(|i| list(&i));
    assert_eq!(files("amd64").unwrap(), ["linux=amd64"]);
    assert_eq!(files("arm64").unwrap(), ["linux=arm64"]);
    let error = "has no variant for linux/riscv64, only linux/arm64, windows/amd64, linux/amd64";
    assert_eq!(files("riscv64").unwrap_err(), error);
    // The configuration of an image without an index says its own.
    let alone = saved("one-variant", &one().bytes());
    let error = "has no variant for linux/arm64, only linux/amd64";
    assert_eq!(Saved::open(&alone.0, "arm64").unwrap_err(), error);
}

/// Every part is used only if it has its digest and its size.
#[test]
fn a_part_with_another_digest_is_refused() {
    let layout = one();
    for i in 0..layout.0.len() - 1 {
        let mut changed = layout.clone();
        let (name, bytes) = &mut changed.0[i];
        // In a text or a file's data, so what it says still reads well.
        match i {
            0 => bytes[512] = b'9',
            1 => *bytes = gzip(&tar(&[file("etc/motd", "9")])),
            _ => {
                *bytes = String::from_utf8_lossy(bytes)
                    .replace('2', "3")
                    .into_bytes()
            }
        }
        assert_ne!(&layout.0[i].1, bytes);
        let digest = name.replace("blobs/sha256/", "sha256:");
        let error = files("digest", &changed.bytes()).unwrap_err();
        // A layer, unless its length gave it away.
        let parts = [digest, format!("layer {}", i + 1)];
        let is = |p: &String| error == format!("{p}: is not what its digest names");
        assert!(parts.iter().any(is), "part {i}: {error}");
    }
    // A compressed layer with its own digest, and another's once unpacked.
    let mut layout = Layout::default();
    let packed = layout.part(
        "application/vnd.oci.image.layer.v1.tar+gzip",
        gzip(&tar(&[])),
    );
    let config = layout.json(&config("amd64", &[sum(b"other")]));
    let image = layout.json(&json!({"config": config, "layers": [packed]}));
    layout.index(&[image]);
    let error = "layer 1: is not what its digest names";
    assert_eq!(files("unpacked", &layout.bytes()).unwrap_err(), error);
}

/// Spec `images`, "A file that changes between two readings".
#[test]
fn what_was_shown_is_what_is_used() {
    let layout = one();
    let file = saved("replaced", &layout.bytes());
    let image = Saved::open(&file.0, "amd64").unwrap();
    // Another file at its name: the one that was shown is still open.
    let next = saved("replacement", b"other");
    fs::rename(&next.0, &file.0).unwrap();
    assert_eq!(list(&image).unwrap(), FILES);
    // The same file written over.
    let file = saved("overwritten", &layout.bytes());
    let image = Saved::open(&file.0, "amd64").unwrap();
    let mut other = layout;
    other.0[0].1[512] = b'9';
    fs::write(&file.0, other.bytes()).unwrap();
    let error = "layer 1: is not what its digest names";
    assert_eq!(list(&image).unwrap_err(), error);
    fs::write(&file.0, b"").unwrap();
    assert!(list(&image).is_err());
}

#[test]
fn a_file_that_is_no_image_is_refused() {
    let refused = |name: &str, bytes: &[u8], error: &str| {
        assert_eq!(files(name, bytes).unwrap_err(), error);
    };
    refused(
        "gz",
        &gzip(b"x"),
        "is compressed: unpack it with `gunzip` first",
    );
    refused("text", b"hello", "ends inside a header");
    let none = "is no saved image, or not a whole one: no manifest.json";
    refused("empty", b"", none);
    refused("other", &tar(&[file("a", "")]), none);
    refused("link", &tar(&[link("index.json", "/etc/passwd")]), none);
    // A repeated layer, as Docker wrote it before layouts.
    let repeated = tar(&[link("2/layer.tar", "../1/layer.tar")]);
    let old = "2/layer.tar is a link to a layer of its own, as `docker save` wrote before Docker \
               25: save it with a newer one";
    refused("repeated", &repeated, old);
    let twice = tar(&[file("index.json", "{}"), file("./index.json", "{}")]);
    refused("twice", &twice, "holds two files index.json");
    let mut two = one();
    let index = two.0.pop().unwrap().1;
    let part = serde_json::from_slice::<Value>(&index).unwrap()["manifests"][0].clone();
    two.index(&[part.clone(), part.clone()]);
    refused("two", &two.bytes(), "holds 2 images: save one alone");
    let many: Vec<_> = (0..4097).map(|i| file(&i.to_string(), "")).collect();
    refused("many", &tar(&many), "holds more than 4096 files");
    let large = tar(&[file("index.json", &" ".repeat((4 << 20) + 1))]);
    refused("large", &large, "index.json: 4194305 bytes are too many");

    // One digest that two readers take for two images.
    let mut both = Layout::default();
    let config = both.json(&config("amd64", &[]));
    let of_both = json!({"config": config, "layers": [], "manifests": [part]});
    let of_both = both.json(&of_both);
    both.index(std::slice::from_ref(&of_both));
    let digest = of_both["digest"].as_str().unwrap();
    refused(
        "both",
        &both.bytes(),
        &format!("{digest}: is no manifest and no index"),
    );

    let mut deep = one();
    let mut part = part;
    deep.0.pop();
    for _ in 0..3 {
        part = deep.json(&json!({"manifests": [part]}));
    }
    deep.index(&[part]);
    refused(
        "deep",
        &deep.bytes(),
        "has an index in an index in an index",
    );

    let zstd = "application/vnd.oci.image.layer.v1.tar+zstd";
    let mut layout = Layout::default();
    let image = layout.image("amd64", &[(zstd, tar(&[]))]);
    layout.index(&[image]);
    refused(
        "zstd",
        &layout.bytes(),
        &format!("has a layer of a kind not read: {zstd}"),
    );
}

/// Names and digests a stranger wrote never lead out of the file, nor onto
/// the terminal as they are.
#[test]
fn a_digest_is_only_a_digest() {
    for digest in [
        "sha256:../../etc/passwd",
        "sha512:00",
        "\u{1b}[2J",
        &sum(b"").to_uppercase(),
    ] {
        let mut layout = Layout::default();
        layout.index(&[json!({"digest": digest, "size": 0})]);
        let error = files("digest-name", &layout.bytes()).unwrap_err();
        assert!(error.starts_with("no SHA-256 digest: "), "{error}");
        assert!(!error.contains('\u{1b}'), "{error}");
    }
}

/// Layers made to reach out of the image or to fill the host, read as `run`
/// has them read: by a confined process, which says what is wrong with them.
#[test]
fn hostile_layers_are_refused_by_the_process_that_reads_them() {
    const GZIP: &str = "application/vnd.oci.image.layer.v1.tar+gzip";
    let read = |saved: &Saved| {
        let job = (&saved.layers[..], &saved.config.config, None);
        super::reader::read(&saved.file, job, |_| Ok(()))
    };
    let of = |layers: &[(&str, Vec<u8>)]| {
        let mut layout = Layout::default();
        let image = layout.image("amd64", layers);
        layout.index(&[image]);
        let file = saved("hostile", &layout.bytes());
        read(&Saved::open(&file.0, "amd64").unwrap())
    };
    let made = of(&layers()).unwrap();
    assert_eq!((made.names, made.data), (3, 4096));
    for (entries, why) in [
        (
            vec![file("../../x", "")],
            "layer 1: ../../x: a path with a \"..\"",
        ),
        (
            vec![link("a", "/etc"), file("a/passwd", "x")],
            "layer 1: a/passwd: a is no directory",
        ),
    ] {
        assert_eq!(of(&[(OCI, tar(&entries))]).unwrap_err(), why);
    }
    let cut = raw(b'0', b"a", b"", &[1; 4096]);
    let why = "layer 1: a: ends inside an entry's data";
    assert_eq!(of(&[(OCI, cut[..1024].to_vec())]).unwrap_err(), why);

    // A few bytes packed, more than a cell can hold in what they say.
    let mut large = raw(b'0', b"a", b"", &[]);
    large[124..135].copy_from_slice(format!("{:011o}", (256 << 20) + 1).as_bytes());
    large[148..156].fill(b' ');
    let sum: u32 = large.iter().map(|&b| u32::from(b)).sum();
    large[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    let why = "layer 1: a: the files take more than 256 MiB";
    assert_eq!(of(&[(GZIP, large)]).unwrap_err(), why);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// A saved image with some bytes changed is the image it says, or refused.
    #[test]
    fn changed_bytes_are_refused_or_change_nothing(
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..4),
    ) {
        let mut bytes = one().bytes();
        for (at, byte) in changes {
            let at = at.index(bytes.len());
            bytes[at] = byte;
        }
        if let Ok(files) = files("fuzz", &bytes) {
            prop_assert_eq!(files, FILES);
        }
    }
}
