//! `rhizo module review` and `rhizo module approve` (task 3.2 of
//! `add-cell-modules`, design D5, "How `rhizo module build`, `review` and
//! `approve` work"): what a built module holds, read from its own
//! snapshot, and the operator's signature that puts it in the catalogue.

use crate::keys::{self, Paths, Signer};
use crate::module::{self, Contents, Manifest, ModuleFile, Purpose, Trust};
use crate::{shown, shown_lines};
use blake2::{Blake2b256, Digest};
use rhizo_fs::{Fs, Kind, OpenFlags};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

/// Where a builder writes its lockfile and installs.
const LOCK: &[u8] = b"/build/lock.txt";
const SITE: &[u8] = b"/usr/lib/python3.13/site-packages";
/// The directory the kernel keeps in a cell's files.
const KEPT: &[u8] = b"/run/rhizo";

/// What directory `dir` of `fs` holds.
fn entries(fs: &mut Fs, dir: &[u8]) -> Result<Vec<(Vec<u8>, Kind)>, String> {
    let flags = OpenFlags {
        read: true,
        directory: true,
        ..OpenFlags::default()
    };
    let fd = fs.open(None, dir, flags, 0).map_err(|e| format!("{e:?}"))?;
    let mut entries = Vec::new();
    let listed = fs.read_dir(fd, |e| {
        if e.name != b"." && e.name != b".." {
            entries.push((e.name.clone(), e.kind));
        }
        true
    });
    let _ = fs.close(fd);
    listed.map_err(|e| format!("{e:?}"))?;
    Ok(entries)
}

/// The files under `dir` in `fs`, with their sizes, by path.
fn files_under(fs: &mut Fs, dir: &[u8], out: &mut Vec<(Vec<u8>, u64)>) -> Result<(), String> {
    for (name, kind) in entries(fs, dir)? {
        let path = [dir, b"/", &name].concat();
        match kind {
            Kind::Dir => files_under(fs, &path, out)?,
            _ => {
                let size = fs.stat(None, &path).map_err(|e| format!("{e:?}"))?.size;
                out.push((path, size));
            }
        }
    }
    out.sort();
    Ok(())
}

/// File `path`'s contents in `fs`.
fn read(fs: &mut Fs, path: &[u8]) -> Result<Vec<u8>, String> {
    let size = fs.stat(None, path).map_err(|e| format!("{e:?}"))?.size;
    let flags = OpenFlags {
        read: true,
        ..OpenFlags::default()
    };
    let fd = fs
        .open(None, path, flags, 0)
        .map_err(|e| format!("{e:?}"))?;
    let mut data = vec![0; usize::try_from(size).map_err(|e| e.to_string())?];
    let got = fs.read(fd, &mut data, Some(0));
    let _ = fs.close(fd);
    data.truncate(got.map_err(|e| format!("{e:?}"))?);
    Ok(data)
}

/// Fails when `sizes` add up to more than a cell's files can hold: only
/// holes do, and hashing them would take for ever.
fn bounded(sizes: impl Iterator<Item = u64>) -> Result<(), String> {
    let mut sizes = sizes;
    match sizes.try_fold(0u64, u64::checked_add) {
        Some(sum) if sum <= rhizo_fs::DATA_MAX => Ok(()),
        _ => Err("its files are larger than a cell's can be: holes".into()),
    }
}

/// The digest of the tree installed in `fs`, as `rhizo_build.py` defines
/// it: BLAKE2b-256 over the files under `site-packages` sorted by path,
/// each as its path, a NUL, its mode in octal, a NUL, its length and its
/// contents. The kernel keeps no modes: a file's is always `0o644`.
pub fn tree_digest(fs: &mut Fs) -> Result<String, String> {
    let mut files = Vec::new();
    files_under(fs, SITE, &mut files)?;
    bounded(files.iter().map(|f| f.1))?;
    let mut hash = Blake2b256::new();
    for (path, size) in files {
        hash.update(&path[SITE.len() + 1..]);
        hash.update(b"\x000o644\0");
        hash.update(size.to_le_bytes());
        hash.update(read(fs, &path)?);
    }
    Ok(module::hex(&hash.finalize()))
}

/// Every path of a cell's files but those the kernel keeps: the digest of
/// a file's contents, nothing for a directory.
pub type Files = BTreeMap<Vec<u8>, Option<[u8; 32]>>;

/// The [`Files`] of `fs`.
pub fn contents(fs: &mut Fs) -> Result<Files, String> {
    let (mut out, mut files) = (Files::new(), Vec::new());
    let mut dirs = vec![Vec::new()];
    while let Some(dir) = dirs.pop() {
        for (name, kind) in entries(fs, if dir.is_empty() { b"/" } else { &dir })? {
            let path = [&dir, &b"/"[..], &name].concat();
            // What the kernel keeps: `/dev` has no contents, and no end.
            if path == KEPT || matches!(kind, Kind::Device(_)) {
                continue;
            }
            if kind == Kind::Dir {
                dirs.push(path.clone());
                out.insert(path, None);
            } else {
                let size = fs.stat(None, &path).map_err(|e| format!("{e:?}"))?.size;
                files.push((path, size));
            }
        }
    }
    bounded(files.iter().map(|f| f.1))?;
    for (path, _) in files {
        let digest = Blake2b256::digest(read(fs, &path)?);
        out.insert(path, Some(digest.into()));
    }
    Ok(out)
}

/// The paths made, removed or changed from `before` to `after`.
pub fn changed(before: &Files, after: &Files) -> Vec<String> {
    let gone = before.keys().filter(|p| !after.contains_key(*p));
    after
        .iter()
        .filter(|(path, now)| before.get(*path) != Some(now))
        .map(|(path, _)| path)
        .chain(gone)
        .map(|p| shown(p))
        .collect()
}

/// The files of module file `bytes`' snapshot.
pub fn snapshot_files(bytes: &[u8], arch: &str) -> Result<Fs, String> {
    let machine = match arch {
        "aarch64" => rhizo_cell::elf::Machine::Aarch64,
        "x86_64" => rhizo_cell::elf::Machine::X86_64,
        other => return Err(format!("no snapshots for architecture `{other}`")),
    };
    let snapshot =
        rhizo_snapshot::Snapshot::from_bytes(bytes.to_vec(), machine, rhizo_snapshot::crc32c)
            .map_err(|e| format!("not a snapshot of a full module: {e:?}"))?;
    Ok(snapshot.files())
}

/// `rhizo module review FILE`: the manifest, the file's size and digest,
/// the egress it requests, the lockfile, and what was installed: the wheels
/// it holds (checked against the lockfile), or its snapshot's files (checked
/// against the manifest's digest of their tree, as their lockfile is).
/// `bytes` are what `file` held, read once by the caller: what is reviewed
/// is what is signed.
pub fn review(file: &Path, bytes: &[u8]) -> Result<String, String> {
    let at = |e: String| format!("{}: {e}", file.display());
    let module = ModuleFile::parse(bytes).map_err(at)?;
    let m = &module.manifest;
    let (lock, holds) = match &module.contents {
        Contents::Snapshot(snapshot) => snapshot_contents(snapshot, m).map_err(at)?,
        Contents::Wheels { lock, wheels } => {
            let mut holds = format!("wheels ({}):\n", wheels.len());
            for wheel in wheels {
                holds += &format!("  {:>10}  sha256:{}\n", wheel.len(), module::sha256(wheel));
            }
            holds += "the files they install are not shown: --files has the running VM install \
                      them, importing nothing, and lists them\n";
            (lock.to_vec(), holds)
        }
    };
    Ok(format!(
        "module {} {} ({} bytes, digest {})\n\nmanifest:\n{}\negress requested: {}\n\nlockfile:\n{}\n{holds}",
        shown(m.name().as_bytes()),
        shown(m.version().as_bytes()),
        bytes.len(),
        module::digest(bytes),
        shown_lines(m.doc.encode().as_bytes()),
        shown(m.doc.str("egress_request").unwrap_or("none").as_bytes()),
        shown_lines(lock.trim_ascii_end())
    ))
}

/// The lockfile in `snapshot` and its installed files, for people.
fn snapshot_contents(snapshot: &[u8], m: &Manifest) -> Result<(Vec<u8>, String), String> {
    let site = |e: String| format!("site-packages: {e}");
    let mut fs = snapshot_files(snapshot, m.doc.str("arch").unwrap_or_default())?;
    let lock = read(&mut fs, LOCK).map_err(|e| format!("its lockfile: {e}"))?;
    if m.doc.str("lockfile_digest") != Some(module::digest(&lock).as_str()) {
        return Err("the lockfile in its files is not the one its manifest names".into());
    }
    let tree = tree_digest(&mut fs).map_err(site)?;
    if m.doc.str("tree_digest") != Some(tree.as_str()) {
        return Err(format!(
            "the files installed are not the tree its manifest names: theirs is {tree}"
        ));
    }
    let memory = "memory: taken on its signer's word. It is in this file, and no lockfile, \
                  file or review says how it came to be\n\n";
    Ok((
        lock,
        memory.to_string() + &installed(&mut fs).map_err(site)?,
    ))
}

/// The files installed in `fs`, for people.
pub fn installed(fs: &mut Fs) -> Result<String, String> {
    let mut installed = Vec::new();
    files_under(fs, SITE, &mut installed)?;
    let mut out = format!("installed ({} files):\n", installed.len());
    for (path, size) in &installed {
        out += &format!("  {size:>10}  {}\n", shown(path));
    }
    Ok(out)
}

/// The module key `key` names, or the only one `trust` holds.
pub fn module_key(trust: &Trust, key: Option<&str>) -> Result<String, String> {
    if let Some(id) = key {
        return Ok(id.to_string());
    }
    let ids: Vec<&String> = trust
        .keys
        .iter()
        .filter(|(_, k)| k.sidecar.purpose == Purpose::Modules)
        .map(|(id, _)| id)
        .collect();
    match ids.as_slice() {
        [id] => Ok((*id).clone()),
        [] => Err("no module key is trusted".into()),
        _ => Err("several module keys are trusted: choose one with --key".into()),
    }
}

/// The `.minisig` of module file `bytes` by `signer` at `trust.now`: its
/// trusted comment `name@version`, `base:<digest>` when it has a base, and
/// the time; checked as `rhizo module load` checks it.
pub fn sign(trust: &Trust, signer: &Signer, bytes: &[u8]) -> Result<String, String> {
    let m = ModuleFile::parse(bytes)?.manifest;
    let id = signer.id();
    let key = trust
        .keys
        .get(&id)
        .filter(|k| k.sidecar.purpose == Purpose::Modules)
        .ok_or_else(|| format!("key {id} is not trusted for modules"))?;
    let mut trusted = format!("{}@{}", m.name(), m.version());
    if let Some(base) = m.base_digest() {
        trusted += &format!(" base:{base}");
    }
    trusted += &format!(" timestamp:{}", trust.now);
    let sig = signer.minisig(&key.public, bytes, &trusted)?;
    trust.verify(bytes, &sig)?;
    Ok(sig)
}

/// `rhizo module approve FILE`: reviewed by the operator, it is signed
/// with module key `key` (default: the only one trusted) and copied with
/// its signature into the catalogue, as an audit record.
pub fn approve(state: &Path, paths: &Paths, file: &Path, key: Option<&str>) -> Result<(), String> {
    let at = |e: String| format!("{}: {e}", file.display());
    let bytes = std::fs::read(file).map_err(|e| at(e.to_string()))?;
    review(file, &bytes)?;
    let trust = paths.load(keys::now())?;
    let id = module_key(&trust, key)?;
    let signer = Signer::of(paths, &id, keys::read_passphrase)?;
    let sig = sign(&trust, &signer, &bytes).map_err(at)?;
    let name = file.file_name().ok_or_else(|| at("names no file".into()))?;
    std::fs::create_dir_all(&paths.catalogue)
        .map_err(|e| format!("{}: {e}", paths.catalogue.display()))?;
    let to = paths.catalogue.join(name);
    crate::private::write(&to, &bytes)?;
    let sig_to = crate::module_cmd::sig_path(&to);
    keys::write(&sig_to, &sig, 0o644, false)?;
    let m = ModuleFile::parse(&bytes)?.manifest;
    crate::audit::append_host(
        &crate::audit::dir(state),
        &json!({
            "kind": "module-approved",
            "name": m.name(),
            "version": m.version(),
            "digest": module::digest(&bytes),
            "key": id,
        }),
    )?;
    println!(
        "approved {} {}: signed with key {id} into {}",
        shown(m.name().as_bytes()),
        shown(m.version().as_bytes()),
        to.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::SecretKey;
    use crate::module::Toml;
    use crate::module::tests::trust;

    /// `module review` lists every file under site-packages, in
    /// subdirectories too, with its size, and reads the lockfile whole.
    #[test]
    fn review_lists_installed_files_with_sizes() {
        let mut fs = Fs::new();
        let put = |fs: &mut Fs, path: &[u8], data: &[u8]| fs.put_file(path, data).unwrap();
        put(&mut fs, &[SITE, b"/demo/__init__.py"].concat(), b"x = 1\n");
        put(&mut fs, &[SITE, b"/top.py"].concat(), b"");
        put(&mut fs, LOCK, b"demo==1.0 --hash=sha256:00\n");
        let mut found = Vec::new();
        files_under(&mut fs, SITE, &mut found).unwrap();
        let site = |p: &str| [SITE, p.as_bytes()].concat();
        assert_eq!(
            found,
            [(site("/demo/__init__.py"), 6), (site("/top.py"), 0)]
        );
        assert_eq!(
            read(&mut fs, LOCK).unwrap(),
            b"demo==1.0 --hash=sha256:00\n"
        );
        assert!(files_under(&mut fs, b"/none", &mut found).is_err());
    }

    fn installed() -> Fs {
        let mut fs = Fs::new();
        let mut put = |path: &[u8], data: &[u8]| fs.put_file(path, data).unwrap();
        put(&[SITE, b"/demo/__init__.py"].concat(), b"x = 1\n");
        put(&[SITE, b"/top.py"].concat(), b"");
        put(b"/app/rhizo_module.py", b"serve");
        put(b"/run/rhizo/generation", b"1");
        fs
    }

    /// The digest is the one `rhizo_build.py` prints for the same files
    /// (computed here by its `tree_digest`), whatever is elsewhere.
    #[test]
    fn tree_digest_is_the_builder_script_s() {
        assert_eq!(
            tree_digest(&mut installed()).unwrap(),
            "8455cf634e0d92a9fb6341b54266999f6adcd233406f9773ca7c66c098c55c66"
        );
    }

    /// Whatever a warm-up does to the files is found, a size kept or not,
    /// inside `site-packages` or not; what the kernel keeps is not looked at.
    #[test]
    fn changed_files_are_named() {
        let before = contents(&mut installed()).unwrap();
        let after = |change: &dyn Fn(&mut Fs)| {
            let mut fs = installed();
            change(&mut fs);
            changed(&before, &contents(&mut fs).unwrap())
        };
        let put = |path: &'static [u8], data: &'static [u8]| {
            move |fs: &mut Fs| fs.put_file(path, data).unwrap()
        };
        assert!(after(&|_| {}).is_empty());
        assert!(after(&put(b"/run/rhizo/generation", b"2")).is_empty());
        assert_eq!(
            after(&put(b"/app/rhizo_module.py", b"SERVE")),
            ["/app/rhizo_module.py"]
        );
        assert_eq!(after(&put(b"/app/new", b"")), ["/app/new"]);
        assert_eq!(
            after(&|fs| fs.mkdir(None, b"/app/dir").unwrap()),
            ["/app/dir"]
        );
        let top = [SITE, b"/top.py"].concat();
        assert_eq!(
            after(&|fs| fs.unlink(None, &top, false).unwrap()),
            [String::from_utf8(top.clone()).unwrap()]
        );
    }

    /// Files larger together than a cell's can be are not hashed.
    #[test]
    fn holes_are_bounded() {
        let mut fs = installed();
        let flags = OpenFlags {
            write: true,
            create: true,
            ..OpenFlags::default()
        };
        let hole = [SITE, b"/hole"].concat();
        let fd = fs.open(None, &hole, flags, 1).unwrap();
        fs.truncate(fd, rhizo_fs::DATA_MAX).unwrap();
        assert!(contents(&mut fs).unwrap_err().contains("holes"));
        assert!(tree_digest(&mut fs).unwrap_err().contains("holes"));
        // Two sizes that add up to nothing in 64 bits.
        assert!(bounded([1 << 63, 1 << 63].into_iter()).is_err());
        assert!(bounded([rhizo_fs::DATA_MAX].into_iter()).is_ok());
    }

    /// `module approve` reviews and signs what one read gave it: the file may
    /// change after. A pipe written once has nothing for a second read.
    #[test]
    fn approve_reads_the_file_once() {
        let dir = std::env::temp_dir().join(format!("rhizo-once-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pipe = dir.join("demo.rhm");
        let name = std::ffi::CString::new(pipe.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `name` is a valid NUL-terminated path for the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let text = "arch = \"x86_64\"\nname = \"demo\"\nversion = \"1.0\"\n";
        let manifest = Manifest::new(Toml::decode(text).unwrap()).unwrap();
        let file = ModuleFile::build(&Contents::Snapshot(b"snapshot"), &manifest);
        let (tx, approved) = std::sync::mpsc::channel();
        let (state, from) = (dir.clone(), pipe.clone());
        std::thread::spawn(move || {
            let paths = Paths::resolve(&state);
            let _ = tx.send(approve(&state, &paths, &from, None));
        });
        std::fs::write(&pipe, file).unwrap();
        let refused = approved
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("it waits to read the file again");
        // Reviewed as far as these bytes go.
        assert!(refused.unwrap_err().contains("not a snapshot"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A module of wheels is reviewed without a VM: the review shows each
    /// wheel's hash, and says that it does not show their files.
    #[test]
    fn review_shows_the_wheels() {
        let file = crate::module::tests::wheels_file(&[b"one", b"two"], |_| {});
        let text = review(Path::new("demo.rzmod"), &file).unwrap();
        for part in [
            "wheels (2):",
            &format!("3  sha256:{}", module::sha256(b"one")),
            &format!("3  sha256:{}", module::sha256(b"two")),
            "files they install are not shown: --files",
            "A.b==1.0",
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
    }

    /// `module approve` signs with the trusted comment `module load`
    /// checks (`name@version timestamp:now`), by the only module key
    /// trusted unless one is named; a key not trusted signs nothing.
    #[test]
    fn approve_signs_what_module_load_accepts() {
        let key = SecretKey::generate().unwrap();
        let other = SecretKey::generate().unwrap();
        let t = trust("approve", &[&key.public().encode()], "");
        let text = "arch = \"x86_64\"\nname = \"demo\"\nversion = \"1.0\"\n";
        let manifest = Manifest::new(Toml::decode(text).unwrap()).unwrap();
        let file = ModuleFile::build(&Contents::Snapshot(b"snapshot"), &manifest);
        let id = key.public().id;
        assert_eq!(module_key(&t, None).unwrap(), id);
        assert_eq!(module_key(&t, Some("named")).unwrap(), "named");
        let sig = sign(&t, &Signer::Key(key), &file).unwrap();
        let (m, _) = t.verify(&file, &sig).unwrap();
        assert_eq!((m.name(), m.version()), ("demo", "1.0"));
        let comment = sig
            .lines()
            .find_map(|l| l.strip_prefix("trusted comment: "));
        assert_eq!(
            comment,
            Some(format!("demo@1.0 timestamp:{}", t.now).as_str())
        );
        let e = sign(&t, &Signer::Key(other), &file).unwrap_err();
        assert!(e.contains("not trusted"), "{e}");
    }
}
