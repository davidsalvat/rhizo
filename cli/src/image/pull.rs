//! `rhizo image`: images by name (design D5 of `add-images`). What a name
//! stood for when it was pulled is what it stands for until it is pulled
//! again.

use super::ask;
use super::name::Name;
use super::registry::Registry;
use super::saved::Sum;
use crate::proxy;
use crate::state::Dir;
use crate::{audit, private, shown, size};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a pull may take before what it left is another's to remove.
const DAY: Duration = Duration::from_secs(24 * 3600);

/// What `rhizo image` is to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Do {
    Pull(Name),
    Ls,
}

/// The images pulled, by [`Name`].
type Pins = BTreeMap<String, Pin>;

/// What a name stands for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub digest: String,
    /// Bytes of its file.
    pub size: u64,
    /// When it was pulled, in seconds since 1970.
    pub pulled: u64,
}

pub fn parse(args: &[String]) -> Result<Do, String> {
    match args {
        [ls] if ls == "ls" => Ok(Do::Ls),
        [pull, name] if pull == "pull" => Ok(Do::Pull(Name::parse(name)?)),
        _ => Err("usage: rhizo image pull <name>, or rhizo image ls".into()),
    }
}

pub fn run(dir: &Dir, what: &Do) -> Result<(), String> {
    match what {
        Do::Pull(name) => {
            let agent = proxy::direct(&proxy::roots(&proxy::Config::default())?)?;
            let (pin, was) =
                pull(dir, name, super::host().0, agent).map_err(|e| format!("{name}: {e}"))?;
            println!("{name} is {}, {}", pin.digest, size(pin.size as usize));
            if let Some(was) = was.filter(|was| was.digest != pin.digest) {
                println!("it was {}", was.digest);
            }
        }
        Do::Ls => print!("{}", table(&pins(dir)?)),
    }
    Ok(())
}

/// Fetches what `name` stands for now, unless it is here, and pins it: the
/// pin, and the one it had.
pub fn pull(
    dir: &Dir,
    name: &Name,
    arch: &str,
    agent: ureq::Agent,
) -> Result<(Pin, Option<Pin>), String> {
    let images = ask::images(dir)?;
    sweep(&images);
    let login = super::login::of(dir, &name.registry)?;
    let registry = Registry::new(agent, &name.registry, &name.path, login);
    let found = registry.find(&name.at, arch)?;
    let digest = found.digest.to_string();
    let at = file(dir, found.digest);
    if !at.is_file() {
        eprintln!("{name}: fetching {}", size(found.size() as usize));
        let mut why = None;
        private::write_with(&at, |out| {
            registry.save(&found, out).map_err(|e| {
                why = Some(e);
                io::ErrorKind::Other.into()
            })
        })
        .map_err(|e| why.unwrap_or(e))?;
    }
    // Two pulls at once each keep the other's pin, and the file of their own.
    let _held = audit::locked(&images.0)?;
    let size = fs::metadata(&at)
        .map_err(|e| format!("cannot be read: {e}"))?
        .len();
    let pin = Pin {
        digest,
        size,
        pulled: crate::keys::now(),
    };
    let mut pins = pins(dir)?;
    let was = pins.insert(name.to_string(), pin.clone());
    let text = serde_json::to_vec(&pins).map_err(|e| e.to_string())?;
    private::write(&images.0.join(PINS), &text)?;
    if let Some(was) = &was
        && pins.values().all(|p| p.digest != was.digest)
        && let Ok(old) = Sum::parse(&was.digest)
    {
        let _ = fs::remove_file(file(dir, old));
    }
    Ok((pin, was))
}

/// The pins' file, among the images'.
const PINS: &str = "pins.json";

/// Where the image `digest` is kept.
pub fn file(dir: &Dir, digest: Sum) -> PathBuf {
    let name = digest.to_string().replace(':', "-");
    dir.0.join("images").join(format!("{name}.tar"))
}

/// The file `run --image` starts `given` from: the one at that path, or else
/// the image pulled by that name.
pub fn found(dir: &Dir, given: &Path) -> Result<PathBuf, String> {
    let name = given.to_str().and_then(|text| Name::parse(text).ok());
    let Some(name) = name.filter(|_| !given.is_file()) else {
        return Ok(given.into());
    };
    let none = || format!("no file, and no image pulled: `rhizo image pull {name}` fetches it");
    let pins = pins(dir)?;
    let pin = pins.get(&name.to_string()).ok_or_else(none)?;
    Ok(file(dir, Sum::parse(&pin.digest)?))
}

pub fn pins(dir: &Dir) -> Result<Pins, String> {
    let at = dir.0.join("images").join(PINS);
    match fs::read(&at) {
        Ok(text) => serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", at.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Pins::new()),
        Err(e) => Err(format!("cannot read {}: {e}", at.display())),
    }
}

/// Removes what pulls that were killed left.
fn sweep(images: &Dir) {
    for entry in fs::read_dir(&images.0).into_iter().flatten().flatten() {
        let part = entry.path().extension().is_some_and(|e| e == "partial");
        let age = || entry.metadata().ok()?.modified().ok()?.elapsed().ok();
        if part && age().is_some_and(|age| age > DAY) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn table(pins: &Pins) -> String {
    let mut out = format!("{:<48} {:>10}  DIGEST\n", "IMAGE", "SIZE");
    for (name, pin) in pins {
        let (name, digest) = (shown(name.as_bytes()), shown(pin.digest.as_bytes()));
        out += &format!("{name:<48} {:>10}  {digest}\n", size(pin.size as usize));
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::image::registry::AT_ONCE;
    use crate::image::saved::Saved;
    use crate::image::saved_tests::tar;
    use crate::image::saved_tests::{Layout, OCI, layers, list};
    use crate::image::tests::file as entry;
    use crate::proxy::tests::{Answer, client, serve_tls, temp};
    use std::collections::BTreeSet;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};

    /// A registry of repository `a/b` and a host its layers are on. The
    /// heads of the requests each got.
    struct Fake {
        registry: u16,
        seen: Arc<Mutex<Vec<String>>>,
        files: Arc<Mutex<Vec<String>>>,
        /// What it holds: a tag or a digest, and the bytes.
        holds: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
        gate: Arc<Gate>,
        /// Requests for layers after which its first token is too old; never
        /// if 0.
        old: Arc<AtomicUsize>,
    }

    /// Holds the layers' host's answers until `need` of them wait.
    #[derive(Default)]
    struct Gate {
        need: AtomicUsize,
        /// How many wait now, and the most there were.
        waits: Mutex<(usize, usize)>,
        more: Condvar,
    }

    impl Gate {
        fn pass(&self) {
            let need = self.need.load(Ordering::Relaxed);
            let mut waits = self.waits.lock().unwrap();
            waits.0 += 1;
            waits.1 = waits.1.max(waits.0);
            self.more.notify_all();
            // Too few for this long are all there will be.
            let limit = Duration::from_secs(if need == usize::MAX { 3600 } else { 20 });
            let few = |w: &mut (usize, usize)| w.1 < need;
            let (mut waits, _) = self.more.wait_timeout_while(waits, limit, few).unwrap();
            waits.0 -= 1;
        }
    }

    fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
        head.lines()
            .find_map(|l| {
                l.split_once(": ")
                    .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            })
            .map(|(_, v)| v)
    }

    /// [`serve_tls`] whose answers are told its port.
    pub fn serve(answer: impl Fn(u16, &str) -> Answer + Send + Sync + 'static) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        serve_tls(listener, move |head| answer(port, head))
    }

    fn path(head: &str) -> &str {
        head.split(' ').nth(1).unwrap()
    }

    impl Fake {
        fn new() -> Self {
            let holds: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
            let seen: Arc<Mutex<Vec<String>>> = Arc::default();
            let files: Arc<Mutex<Vec<String>>> = Arc::default();
            let (gate, old): (Arc<Gate>, Arc<AtomicUsize>) = Default::default();
            let (blobs, heads) = (Arc::clone(&holds), Arc::clone(&files));
            let held = Arc::clone(&gate);
            let host = serve(move |_, head| {
                heads.lock().unwrap().push(head.into());
                let digest = path(head).strip_prefix("/files/").unwrap();
                let digest = digest.strip_suffix("?signature=s3cret").unwrap();
                let blob = blobs.lock().unwrap().get(digest).cloned();
                let Some(blob) = blob else {
                    return (404, vec![], vec![]);
                };
                held.pass();
                (200, vec![], blob)
            });
            let (parts, heads) = (Arc::clone(&holds), Arc::clone(&seen));
            let (after, asked) = (Arc::clone(&old), AtomicUsize::new(0));
            let registry = serve(move |port, head| -> Answer {
                heads.lock().unwrap().push(head.into());
                let path = path(head);
                let blob = path.strip_prefix("/v2/a/b/blobs/");
                let asked = asked.fetch_add(blob.is_some().into(), Ordering::Relaxed);
                let after = after.load(Ordering::Relaxed);
                let token = ["t0ken", "t0ken2"][usize::from(after > 0 && asked > after)];
                if path.starts_with("/token") {
                    let token = format!(r#"{{"access_token":"{token}"}}"#);
                    return (200, vec![], token.into_bytes());
                }
                let bearer = format!("Bearer {token}");
                if header(head, "authorization") != Some(&bearer) {
                    let realm = format!("https://127.0.0.1:{port}/token?x=1");
                    let wants = format!(r#"Bearer realm="{realm}",service="a, b",scope="all""#);
                    return (401, vec![("WWW-Authenticate".into(), wants)], vec![]);
                }
                if let Some(digest) = blob {
                    let to = format!("https://localhost:{host}/files/{digest}?signature=s3cret");
                    return (307, vec![("Location".into(), to)], vec![]);
                }
                let what = path.strip_prefix("/v2/a/b/manifests/").unwrap_or_default();
                match parts.lock().unwrap().get(what) {
                    Some(bytes) => (200, vec![], bytes.clone()),
                    None => (404, vec![], vec![]),
                }
            });
            Self {
                registry,
                seen,
                files,
                holds,
                gate,
                old,
            }
        }

        fn name(&self, at: &str) -> Name {
            Name::parse(&format!("127.0.0.1:{}/a/b{at}", self.registry)).unwrap()
        }

        /// Pushes an image of `layers` for two architectures as `tag`; the
        /// digest of its index.
        fn push(&self, tag: &str, layers: &[(&str, Vec<u8>)]) -> String {
            let mut layout = Layout::default();
            let parts = ["arm64", "amd64"].map(|arch| {
                let mut part = layout.image(arch, layers);
                part["platform"] = serde_json::json!({"architecture": arch, "os": "linux"});
                part
            });
            layout.index(&parts);
            let mut holds = self.holds.lock().unwrap();
            let mut digest = String::new();
            for (name, bytes) in layout.0 {
                if name == "index.json" {
                    digest = Sum::of(&bytes).to_string();
                    holds.insert(tag.into(), bytes.clone());
                    holds.insert(digest.clone(), bytes);
                } else {
                    holds.insert(name.replace("blobs/sha256/", "sha256:"), bytes);
                }
            }
            digest
        }
    }

    fn state(tag: &str) -> Dir {
        Dir(temp(&format!("image-{tag}")))
    }

    fn files(dir: &Dir, pin: &Pin) -> Vec<String> {
        let at = file(dir, Sum::parse(&pin.digest).unwrap());
        list(&Saved::open(&at, "amd64").unwrap()).unwrap()
    }

    /// Pulled from a registry that wants a token and has its layers on
    /// another host, an image is one that `run` reads; that host and the
    /// token service get no token.
    #[test]
    fn an_image_is_pulled() {
        let (fake, dir) = (Fake::new(), state("pull"));
        let digest = fake.push("1", &layers());
        let (pin, was) = pull(&dir, &fake.name(":1"), "amd64", client()).unwrap();
        assert_eq!((&pin.digest, was), (&digest, None));
        assert_eq!(files(&dir, &pin), ["bin->usr/bin", "etc/", "etc/motd=2"]);
        let seen = fake.seen.lock().unwrap().clone();
        let tokens: Vec<_> = seen
            .iter()
            .filter(|h| path(h).starts_with("/token"))
            .collect();
        let [token] = tokens[..] else {
            panic!("asked once: {seen:?}");
        };
        let scope = "/token?x=1&service=a%2C%20b&scope=repository%3Aa%2Fb%3Apull";
        assert_eq!(path(token), scope);
        let there = fake.files.lock().unwrap().clone();
        assert_eq!(there.len(), 3, "a configuration and two layers");
        for head in there.iter().chain([token]) {
            assert_eq!(header(head, "authorization"), None, "{head}");
        }
        // By its digest it is the same, and here already.
        let (same, _) = pull(&dir, &fake.name(&format!("@{digest}")), "amd64", client()).unwrap();
        assert_eq!(same.digest, digest);
        assert_eq!(fake.files.lock().unwrap().len(), 3);
        assert_eq!(pins(&dir).unwrap().len(), 2);
        let _ = fs::remove_dir_all(&dir.0);
    }

    /// Spec `images`, "A tag that moved": a name stands for what it was until
    /// it is pulled again; then what no name stands for goes.
    #[test]
    fn a_tag_that_moved_is_pinned_until_pulled_again() {
        let (fake, dir) = (Fake::new(), state("moved"));
        let one = fake.push("1", &layers());
        pull(&dir, &fake.name(":1"), "amd64", client()).unwrap();
        let two = fake.push("1", &[(OCI, tar(&[entry("new", "x")]))]);
        let name = fake.name(":1").to_string();
        assert_eq!(pins(&dir).unwrap()[&name].digest, one);
        let runs = || found(&dir, Path::new(&name)).unwrap();
        assert_eq!(runs(), file(&dir, Sum::parse(&one).unwrap()));
        let (pin, was) = pull(&dir, &fake.name(":1"), "amd64", client()).unwrap();
        assert_eq!((&pin.digest, &was.unwrap().digest), (&two, &one));
        assert_eq!(files(&dir, &pin), ["new=x"]);
        assert_eq!(runs(), file(&dir, Sum::parse(&two).unwrap()));
        assert_eq!(pins(&dir).unwrap()[&name], pin);
        assert!(!file(&dir, Sum::parse(&one).unwrap()).exists());
        assert!(table(&pins(&dir).unwrap()).contains(&name));
        let _ = fs::remove_dir_all(&dir.0);
    }

    /// A path is a file's first, then a name's.
    #[test]
    fn what_was_not_pulled_is_told() {
        let dir = state("none");
        let why = found(&dir, Path::new("alpine")).unwrap_err();
        let why = why.strip_prefix("no file, and no image pulled: ").unwrap();
        assert_eq!(
            why,
            "`rhizo image pull docker.io/library/alpine:latest` fetches it"
        );
        for path in ["/proc/self/exe", "./missing.tar"].map(Path::new) {
            assert_eq!(found(&dir, path).unwrap(), path);
        }
    }

    /// An image of `n` layers, each a file of its own.
    fn many(n: usize) -> Vec<(&'static str, Vec<u8>)> {
        let file = |i| (OCI, tar(&[entry(&format!("f{i:02}"), &"x".repeat(i))]));
        (0..n).map(file).collect()
    }

    /// Several layers come at once, but no more than [`AT_ONCE`], and with one
    /// token: also when it gets too old for all of them.
    #[test]
    fn layers_are_fetched_at_once() {
        let (fake, dir) = (Fake::new(), state("at-once"));
        fake.push("1", &many(20));
        // The layers wait until so many are asked for.
        fake.gate.need.store(AT_ONCE, Ordering::Relaxed);
        fake.old.store(1, Ordering::Relaxed);
        let (pin, _) = pull(&dir, &fake.name(":1"), "amd64", client()).unwrap();
        let expected = (0..20).map(|i| format!("f{i:02}={}", "x".repeat(i)));
        assert_eq!(files(&dir, &pin), expected.collect::<Vec<_>>());
        assert_eq!(
            fake.gate.waits.lock().unwrap().1,
            AT_ONCE,
            "the most at once"
        );
        let seen = fake.seen.lock().unwrap();
        let tokens = seen.iter().filter(|h| path(h).starts_with("/token"));
        assert_eq!(tokens.count(), 2);
        let _ = fs::remove_dir_all(&dir.0);
    }

    /// One that fails ends the pull while the others get no answer, and leaves
    /// nothing.
    #[test]
    fn a_layer_that_fails_ends_the_others() {
        let (fake, dir) = (Fake::new(), state("one-fails"));
        fake.push("1", &many(3));
        let bad = Sum::of(&many(3)[1].1).to_string();
        fake.holds.lock().unwrap().remove(&bad);
        fake.gate.need.store(usize::MAX, Ordering::Relaxed);
        let why = pull(&dir, &fake.name(":1"), "amd64", client()).unwrap_err();
        assert_eq!(why, "is not there");
        assert_eq!(fs::read_dir(dir.0.join("images")).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir.0);
    }

    /// What is not what its digest names is refused, whatever part it is and
    /// however long, and leaves neither a file nor a pin.
    #[test]
    fn a_wrong_part_is_refused() {
        let (fake, dir) = (Fake::new(), state("wrong"));
        let digest = fake.push("1", &layers());
        let name = fake.name(&format!("@{digest}"));
        pull(&dir, &name, "amd64", client()).unwrap();
        fs::remove_dir_all(dir.0.join("images")).unwrap();
        // Not the other architecture's, which nobody asked for.
        let mut asked = fake.seen.lock().unwrap().clone();
        asked.retain(|head| !path(head).starts_with("/token"));
        let part = |head: &String| path(head).rsplit('/').next().unwrap().to_string();
        let asked: BTreeSet<_> = asked.iter().map(part).collect();
        assert_eq!(
            asked.len(),
            5,
            "an index, a manifest, a configuration, two layers"
        );
        for part in asked {
            let bytes = fake.holds.lock().unwrap()[&part].clone();
            let changed = [
                bytes.iter().map(|b| b ^ 1).collect(),
                bytes[..bytes.len() - 1].to_vec(),
                [&bytes[..], b" "].concat(),
            ];
            for wrong in changed {
                fake.holds.lock().unwrap().insert(part.clone(), wrong);
                let why = pull(&dir, &name, "amd64", client()).unwrap_err();
                assert!(why.starts_with(&part) && !why.contains("s3cret"), "{why}");
                let left = fs::read_dir(dir.0.join("images")).unwrap();
                let left: Vec<_> = left.map(|e| e.unwrap().file_name()).collect();
                assert_eq!(left, [""; 0], "{part}");
            }
            fake.holds.lock().unwrap().insert(part, bytes);
        }
        let _ = fs::remove_dir_all(&dir.0);
    }

    /// Why a pull from a registry that answers with `answer` fails.
    fn refused(dir: &Dir, answer: impl Fn(u16) -> Answer + Send + Sync + 'static) -> String {
        let port = serve(move |port, _| answer(port));
        let name = Name::parse(&format!("127.0.0.1:{port}/a")).unwrap();
        pull(dir, &name, "amd64", client()).unwrap_err()
    }

    /// A registry that sends on without TLS, for ever or nowhere, one whose
    /// token service has no TLS, and one without the image.
    #[test]
    fn a_registry_that_misleads_is_refused() {
        let dir = state("misled");
        let to = |at: String| (302, vec![("Location".into(), at)], vec![]);
        let wants = |what: &str| (401, vec![("WWW-Authenticate".into(), what.into())], vec![]);
        let plain = "was sent on to what is no https:// address";
        assert_eq!(
            refused(&dir, move |_| to("http://127.0.0.1/s3cret".into())),
            plain
        );
        let often = refused(&dir, move |port| to(format!("https://127.0.0.1:{port}/")));
        assert_eq!(often, "was sent on too often");
        assert_eq!(
            refused(&dir, |_| (302, vec![], vec![])),
            "was sent on to nowhere"
        );
        let plain = "its token service has no https:// address";
        assert_eq!(
            refused(&dir, move |_| wants(r#"Bearer realm="http://x/""#)),
            plain
        );
        assert_eq!(
            refused(&dir, move |_| wants("Bearer é")),
            "is not for everybody"
        );
        assert_eq!(
            refused(&dir, move |_| wants("Basic realm=\"x\"")),
            "is not for everybody: `rhizo registry login`"
        );
        assert_eq!(refused(&dir, |_| (404, vec![], vec![])), "is not there");
        assert_eq!(
            refused(&dir, |_| (500, vec![], vec![])),
            "its registry answered 500"
        );
        let long = refused(&dir, |_| (200, vec![], vec![b' '; (4 << 20) + 1]));
        assert_eq!(long, "latest: over 4194304 bytes are too many");
        let _ = fs::remove_dir_all(&dir.0);
    }

    /// A manifest may name anything. What names no part, is not whole in a
    /// saved image or cannot be one is refused before it is asked for.
    #[test]
    fn a_manifest_that_misleads_is_refused() {
        let dir = state("hostile");
        let sum = |i: usize| Sum::of(&i.to_le_bytes()).to_string();
        let layer = |digest: String, size: u64, kind: &str| serde_json::json!({"mediaType": kind, "digest": digest, "size": size});
        let many = (0..129).map(|i| layer(sum(i), 1, OCI)).collect();
        for (layers, why) in [
            (
                vec![layer("sha256:../../../x".into(), 1, OCI)],
                "no SHA-256",
            ),
            (vec![layer("../../../x".into(), 1, OCI)], "no SHA-256"),
            (vec![layer(sum(0), 1 << 30, OCI)], "are too large"),
            (
                vec![layer(sum(0), u64::MAX, OCI), layer(sum(1), 9, OCI)],
                "are too large",
            ),
            (vec![layer(sum(0), 1, &format!("{OCI}+zstd"))], "zstd"),
            (many, "more than 128 layers"),
        ] {
            let config = layer(sum(200), 1, "application/json");
            let manifest = serde_json::json!({"config": config, "layers": layers});
            let manifest = manifest.to_string().into_bytes();
            let got = refused(&dir, move |_| (200, vec![], manifest.clone()));
            assert!(got.contains(why), "{got}");
            let left = fs::read_dir(dir.0.join("images")).unwrap();
            assert_eq!(left.count(), 0, "{why}");
        }
        let _ = fs::remove_dir_all(&dir.0);
    }

    /// A registry whose certificate nobody known signed is not asked.
    #[test]
    fn an_unknown_registry_is_refused() {
        let (fake, dir) = (Fake::new(), state("unknown"));
        fake.push("1", &layers());
        let agent = proxy::direct(&proxy::roots(&proxy::Config::default()).unwrap()).unwrap();
        let why = pull(&dir, &fake.name(":1"), "amd64", agent).unwrap_err();
        assert!(why.contains("certificate"), "{why}");
        assert!(fake.seen.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir.0);
    }
}
