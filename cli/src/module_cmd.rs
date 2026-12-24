//! `rhizo module` (task 2.2 of `add-cell-modules`, design D4 and D4a):
//! loading verified module files into the kernel's module table, listing
//! and unloading them, checking loaded and catalogue modules against the
//! trust directory, and signing a catalogue file again.

use crate::args::Module;
use crate::build::until;
use crate::client::Client;
use crate::keys::{self, Paths, Signer};
use crate::module::{self, Signature, Trust, Value};
use crate::state::Dir;
use rhizo_control::cell::lockfiles_left;
use rhizo_control::{Body, ModuleInfo, Placement, Request};
use std::path::{Path, PathBuf};

/// How soon a key's end counts as about to expire for `module check`.
const SOON: u64 = 30 * 86_400;

pub fn run(dir: &Dir, command: Module) -> Result<(), String> {
    let paths = Paths::resolve(&dir.0);
    let now = keys::now();
    match command {
        Module::Load { file, unsigned } => load(dir, &paths, &file, unsigned, now),
        Module::List => {
            let rows = table(&mut Client::connect(dir)?)?;
            for m in &rows {
                println!("{}", row(m));
            }
            println!("{} loaded", rows.len());
            Ok(())
        }
        Module::Check => check(dir, &paths, now),
        Module::Unload {
            name,
            version,
            kill,
        } => unload(dir, &name, version.as_deref(), kill),
        Module::Resign { file, key } => resign(&paths, &file, key.as_deref(), now),
        Module::Build(options) => crate::build::build(dir, &options),
        Module::Review { file } => {
            let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            print!("{}", crate::review::review(&file, &bytes)?);
            Ok(())
        }
        Module::Approve { file, key } => {
            crate::review::approve(&dir.0, &paths, &file, key.as_deref())
        }
        Module::Request => {
            let mut client = Client::connect(dir)?;
            let mut call = |request: &Request| Ok(client.call(request)?.body);
            print!("{}", requests(&dir.0.join("requests"), &mut call)?);
            Ok(())
        }
    }
}

/// Takes the lockfiles that wait in the kernel, some with each reply, and
/// saves each reply's in `saved` before it asks for more, as the kernel
/// forgot them. Returns how many. A cell may ask again as soon as its
/// lockfile is taken, so it stops at the first reply with room to spare,
/// which left none. Cells that keep the replies full do not keep it going
/// either: a cell has one waiting at most, so no more waited at the first
/// reply than it held and cells ran right after.
fn take(
    saved: &Path,
    call: &mut dyn FnMut(&Request) -> Result<Body, String>,
) -> Result<usize, String> {
    let (mut new, mut most) = (0, None);
    loop {
        let taken = match call(&Request::ModuleRequests)? {
            Body::ModuleRequests(taken) => taken,
            other => return Err(format!("unexpected reply {other:?}")),
        };
        for m in &taken {
            save(saved, m)?;
        }
        new += taken.len();
        if !lockfiles_left(taken.iter().map(|m| m.lockfile.len())) {
            return Ok(new);
        }
        let most = match most {
            Some(most) => most,
            None => match call(&Request::Stats)? {
                Body::Stats(s) => *most.insert(new + s.running as usize),
                other => return Err(format!("unexpected reply {other:?}")),
            },
        };
        if new >= most {
            return Ok(new);
        }
    }
}

/// `rhizo module request` (task 3.2b, design D5): the lockfiles taken from
/// the kernel with `call`, saved in `saved` as `<number>-cell<asker>.lock`,
/// then every lockfile saved there, for people: the operator builds one
/// with `rhizo module build`, and removes its file once dealt with.
pub fn requests(
    saved: &Path,
    call: &mut dyn FnMut(&Request) -> Result<Body, String>,
) -> Result<String, String> {
    let at = |e: std::io::Error| format!("{}: {e}", saved.display());
    std::fs::create_dir_all(saved).map_err(at)?;
    let new = take(saved, call)?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(saved)
        .map_err(at)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "lock"))
        .collect();
    files.sort();
    let mut out = String::new();
    for path in &files {
        let text = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let (id, cell) = name.split_once("-cell").unwrap_or((&name, "?"));
        let cell = cell.split('.').next().unwrap_or(cell);
        out += &format!(
            "request {id} from cell {cell} ({} bytes, {}):\n",
            text.len(),
            path.display()
        );
        for line in String::from_utf8_lossy(&text).lines() {
            out += &format!("  {}\n", crate::shown(line.as_bytes()));
        }
    }
    out += &format!("{new} new, {} waiting\n", files.len());
    Ok(out)
}

/// Saves the lockfile of request `m` in `saved` as `<number>-cell<asker>.lock`.
/// Numbers start again with each VM: a file of that name from an earlier one
/// stays, and this one is `<number>-cell<asker>.<n>.lock`.
fn save(saved: &Path, m: &rhizo_control::ModuleRequest) -> Result<(), String> {
    let name = format!("{}-cell{}", m.id, m.cell);
    let mut path = saved.join(format!("{name}.lock"));
    let mut n = 1;
    let mut file = loop {
        match std::fs::File::create_new(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                n += 1;
                path = saved.join(format!("{name}.{n}.lock"));
            }
            other => break other.map_err(|e| format!("{}: {e}", path.display()))?,
        }
    };
    std::io::Write::write_all(&mut file, &m.lockfile)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The kernel's module table.
pub fn table(client: &mut Client) -> Result<Vec<ModuleInfo>, String> {
    match client.call(&Request::Modules)?.body {
        Body::Modules(rows) => Ok(rows),
        other => Err(format!("unexpected reply {other:?}")),
    }
}

/// A module of the table, for people.
fn row(m: &ModuleInfo) -> String {
    format!(
        "{} {}  digest {}...  template {}{}  children {:?}",
        crate::shown(&m.name),
        crate::shown(&m.version),
        &module::digest_text(&m.digest)[..16],
        m.template,
        if m.unsigned { "  unsigned" } else { "" },
        m.children
    )
}

/// The trust directory, or `None` when there is none and `needed` is
/// false.
fn trust(paths: &Paths, now: u64, needed: bool) -> Result<Option<Trust>, String> {
    if !needed && !paths.trust.exists() {
        return Ok(None);
    }
    paths.load(now).map(Some)
}

/// `<file>.minisig`.
pub fn sig_path(file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.minisig", file.display()))
}

/// `rhizo module load`: checks the file ([`module::admit`]), loads its
/// snapshot as a template and registers it in the module table, the
/// template ended if the table refuses it.
fn load(dir: &Dir, paths: &Paths, file: &Path, unsigned: bool, now: u64) -> Result<(), String> {
    let at = |e: String| format!("{}: {e}", file.display());
    let bytes = std::fs::read(file).map_err(|e| at(e.to_string()))?;
    let sig = match unsigned {
        true => None,
        false => {
            let path = sig_path(file);
            Some(
                std::fs::read_to_string(&path)
                    .map_err(|e| format!("{}: {e} (load it --unsigned?)", path.display()))?,
            )
        }
    };
    let trust = trust(paths, now, !unsigned)?;
    let mut client = Client::connect(dir)?;
    let loaded = table(&mut client)?;
    let arch = client.info.arch.clone();
    let a = module::admit(&bytes, sig.as_deref(), trust.as_ref(), &arch, &loaded).map_err(at)?;
    if std::env::var_os("MEASURE_STAGE").is_some() {
        let t0 = std::time::Instant::now();
        stage(&mut client, &bytes, &arch, None, false)?;
        stage(
            &mut client,
            &bytes,
            &arch,
            Some(&dir.0.join("proxy/cache/sha256")),
            false,
        )?;
        stage(
            &mut client,
            &bytes,
            &arch,
            Some(&dir.0.join("proxy/cache/sha256")),
            true,
        )?;
        println!(
            "MEASURE files first took {:.3?} with its checks",
            t0.elapsed()
        );
    }
    let t0 = std::time::Instant::now();
    let reply = crate::send_load(
        &mut client,
        a.snapshot.to_vec(),
        true,
        Placement::root(),
        Vec::new(),
    )
    .map_err(at)?;
    let Body::Cell(template) = reply.body else {
        return Err(format!("unexpected reply {:?}", reply.body));
    };
    let (name, version) = (a.manifest.name(), a.manifest.version());
    let registered = client.call(&Request::LoadModule {
        template,
        name: name.as_bytes().to_vec(),
        version: version.as_bytes().to_vec(),
        digest: a.digest,
        unsigned: a.unsigned,
        egress: a.egress,
        min: a.min,
    });
    if let Err(e) = registered {
        let _ = client.call(&Request::Kill(template));
        return Err(at(e));
    }
    println!("MEASURE load today {:.3?}", t0.elapsed());
    println!(
        "loaded module {name} {version}{} as template {template} (digest {}...)",
        if a.unsigned { ", unsigned" } else { "" },
        &module::digest_text(&a.digest)[..16]
    );
    Ok(())
}

/// MEASURE: loads the module `bytes` files first: this VM's own interpreter,
/// suspended at `ready`, gets the module's tree and then warms up.
fn stage(
    client: &mut Client,
    bytes: &[u8],
    arch: &str,
    wheels: Option<&Path>,
    live: bool,
) -> Result<(), String> {
    let limit = || Some(std::time::Instant::now() + std::time::Duration::from_secs(240));
    struct NoFrames;
    impl rhizo_hal::PhysicalMemory for NoFrames {
        fn read_u64(&self, _: u64) -> u64 {
            unreachable!("a file's pages are in its bytes")
        }
        fn write_u64(&mut self, _: u64, _: u64) {}
    }
    const SCRIPT: &str = "\
import _imp, contextlib, hashlib, importlib._bootstrap_external, json, os, socket, struct, sys, time, zlib
sys.path.insert(0, '/app')
import rhizo_module
SITE = os.path.join(os.path.dirname(os.__file__), 'site-packages')
print('ready', flush=True)
while not os.path.exists(SITE) and not os.path.exists('/build/wheels') and not os.path.exists('/build/go'):
    time.sleep(0.01)
if os.path.exists('/build/go'):
    os.makedirs('/build/wheels')
    for sha in sorted(os.listdir('/build/parts')):
        d = '/build/parts/' + sha + '/'
        with open('/build/wheels/' + sha, 'wb') as out:
            for part in sorted(os.listdir(d)):
                with open(d + part, 'rb') as f:
                    out.write(f.read())
                os.unlink(d + part)
if os.path.exists('/build/wheels'):
    t0 = time.monotonic()
    args, sys.argv = sys.argv, sys.argv[:1]
    import rhizo_build
    sys.argv = args
    os.makedirs(SITE, exist_ok=True)
    for sha in sorted(os.listdir('/build/wheels')):
        with open('/build/wheels/' + sha, 'rb') as f:
            wheel = f.read()
        if hashlib.sha256(wheel).hexdigest() != sha:
            sys.exit('hash')
        rhizo_build.install(wheel)
        os.unlink('/build/wheels/' + sha)
        del wheel
    t1 = time.monotonic()
    rhizo_build.compile_tree(SITE)
    print('MEASURE unpack %.3f compile %.3f' % (t1 - t0, time.monotonic() - t1), flush=True)
sys.dont_write_bytecode = True
if SITE not in sys.path:
    sys.path.append(SITE)
rhizo_module.serve('repl:python', sys.argv[1:])
";
    let file = module::ModuleFile::parse(bytes)?;
    let mut from = crate::review::snapshot_files(file.snapshot, arch)?;
    let mut paths = Vec::new();
    crate::review::files_under(&mut from, crate::review::SITE, &mut paths)?;
    let mut files = Vec::new();
    for (path, _) in paths {
        let data = crate::review::read(&mut from, &path)?;
        files.push((path, data));
    }
    if let Some(dir) = wheels {
        files.clear();
        let lock = crate::review::read(&mut from, b"/build/lock.txt")?;
        let lock = String::from_utf8_lossy(&lock).into_owned();
        for sha in lock.split("--hash=sha256:").skip(1) {
            let sha = &sha[..64];
            let data = std::fs::read(dir.join(sha)).map_err(|e| format!("{sha}: {e}"))?;
            files.push((format!("/build/wheels/{sha}").into_bytes(), data));
        }
    }
    let raw: usize = files.iter().map(|(_, d)| d.len()).sum();
    let mut argv = vec!["/usr/bin/python3".to_string(), "/app/stage.py".into()];
    if bytes.windows(11).any(|w| w == b"rhizo_demo\"") {
        argv.push("rhizo_demo".into());
    }
    let mut marks = Vec::new();
    let mut last = std::time::Instant::now();
    let mut mark = |what: String| {
        marks.push(format!("{what} {:.3?}", last.elapsed()));
        last = std::time::Instant::now();
    };
    let reply = client.call(&Request::Run(rhizo_control::Run {
        image: b"cpython".to_vec(),
        files_from: b"cpython-files".to_vec(),
        argv: argv.into_iter().map(String::into_bytes).collect(),
        envp: vec![b"PYTHONHASHSEED=0".to_vec()],
        files: vec![(b"/app/stage.py".to_vec(), SCRIPT.as_bytes().to_vec())],
        watch: true,
        ..rhizo_control::Run::default()
    }))?;
    let Body::Cell(id) = reply.body else {
        return Err("no cell".into());
    };
    until(client, id, reply.id, Some("stage"), "ready", limit())?;
    mark("start to ready".into());
    let (id, watch) = if live {
        let write = |client: &mut Client, path: Vec<u8>, data: &[u8]| {
            client
                .call(&Request::WriteFile {
                    cell: id,
                    path,
                    data: data.to_vec(),
                })
                .map(|_| ())
        };
        for (path, data) in &files {
            let sha = String::from_utf8_lossy(&path[path.len() - 64..]).into_owned();
            for (i, part) in data.chunks((1 << 20) - 4096).enumerate() {
                write(
                    client,
                    format!("/build/parts/{sha}/{i:05}").into_bytes(),
                    part,
                )?;
            }
        }
        write(client, b"/build/go".to_vec(), b"")?;
        mark("LIVE, written".into());
        (id, reply.id)
    } else {
        client.call(&Request::Suspend(id))?;
        let saved = crate::build::save(client, id)?;
        client.call(&Request::Kill(id))?;
        mark(format!("save ({} bytes)", saved.len()));
        let machine = match arch {
            "aarch64" => rhizo_cell::elf::Machine::Aarch64,
            _ => rhizo_cell::elf::Machine::X86_64,
        };
        let mut snap = rhizo_snapshot::Snapshot::from_bytes(saved, machine, rhizo_snapshot::crc32c)
            .map_err(|e| format!("{e:?}"))?;
        let mut fs = snap.files();
        for (path, data) in &files {
            fs.put_file(path, data).map_err(|e| format!("{e:?}"))?;
        }
        snap.set_files(&fs);
        let staged = snap.export(&NoFrames, rhizo_snapshot::crc32c);
        mark(format!("files in ({} bytes)", staged.len()));
        let reply = crate::send_load(client, staged, false, Placement::root(), Vec::new())?;
        let Body::Cell(id) = reply.body else {
            return Err("no cell".into());
        };
        mark("load".into());
        let watch = client.call(&Request::Output(id))?.id;
        client.call(&Request::Resume(id))?;
        (id, watch)
    };
    until(client, id, watch, Some("stage"), "warm", limit())?;
    mark("to warm".into());
    client.call(&Request::Freeze(id))?;
    mark("freeze".into());
    println!(
        "MEASURE files first: module file {} bytes, its {} files {raw} bytes: {}",
        bytes.len(),
        files.len(),
        marks.join(", ")
    );
    let t0 = std::time::Instant::now();
    let saved = crate::build::save(client, id)?;
    let saving = t0.elapsed();
    let mut after = crate::review::snapshot_files(&saved, arch)?;
    let tree = crate::review::tree_digest(&mut after)?;
    println!(
        "MEASURE check: the tree is {} the module's; save {saving:.3?} ({} bytes), with its digest {:.3?}",
        if tree == crate::review::tree_digest(&mut from)? {
            "exactly"
        } else {
            "NOT"
        },
        saved.len(),
        t0.elapsed()
    );
    client.call(&Request::Kill(id))?;
    Ok(())
}

/// `rhizo module unload`: `name` at `version`, which may be left out
/// when one version of it is loaded.
fn unload(dir: &Dir, name: &str, version: Option<&str>, kill: bool) -> Result<(), String> {
    let mut client = Client::connect(dir)?;
    let version = match version {
        Some(v) => v.to_string(),
        None => {
            let rows = table(&mut client)?;
            let versions: Vec<String> = rows
                .iter()
                .filter(|m| m.name == name.as_bytes())
                .map(|m| String::from_utf8_lossy(&m.version).into_owned())
                .collect();
            match versions.as_slice() {
                [v] => v.clone(),
                [] => return Err(format!("no module {name} is loaded")),
                _ => {
                    return Err(format!(
                        "{name} is loaded at versions {}: name one as {name}@<version>",
                        versions.join(", ")
                    ));
                }
            }
        }
    };
    let reply = client.call(&Request::UnloadModule {
        name: name.as_bytes().to_vec(),
        version: version.as_bytes().to_vec(),
        kill,
    })?;
    let Body::Cells(ended) = reply.body else {
        return Err(format!("unexpected reply {:?}", reply.body));
    };
    println!(
        "unloaded module {name} {}",
        crate::shown(version.as_bytes())
    );
    if kill {
        println!("ended its children {ended:?}");
    }
    Ok(())
}

/// What `module check` finds: loaded modules `trust` revokes, and
/// catalogue files (`(path, file, signature)`) refused or whose key's
/// validity ends within [`SOON`] of `trust.now`. One line each.
pub fn findings(
    trust: &Trust,
    loaded: &[ModuleInfo],
    catalogue: &[(PathBuf, Vec<u8>, String)],
) -> Vec<String> {
    let mut out = Vec::new();
    for m in loaded {
        let d = module::digest_text(&m.digest);
        if let Some(entry) = trust.revoked.tables.get(&format!("digest.{d}")) {
            let reason = match entry.get("reason") {
                Some(Value::Str(r)) => r.as_str(),
                _ => "",
            };
            out.push(format!(
                "revoked: loaded module {} {} (digest {}...), children {:?}: {reason}; \
                 rhizo module unload {}@{} [--kill]",
                crate::shown(&m.name),
                crate::shown(&m.version),
                &d[..16],
                m.children,
                crate::shown(&m.name),
                crate::shown(&m.version),
            ));
        }
    }
    for (path, file, sig) in catalogue {
        if let Err(e) = trust.verify(file, sig) {
            out.push(format!("refused: {}: {e}", path.display()));
            continue;
        }
        let key = Signature::parse(sig)
            .ok()
            .and_then(|s| trust.keys.get(&s.key).cloned());
        if let Some(end) = key.and_then(|k| k.sidecar.not_after)
            && end <= trust.now + SOON
        {
            out.push(format!(
                "expires: {}: its key's validity ends at {end}, in {} days (rhizo module resign)",
                path.display(),
                (end - trust.now) / 86_400
            ));
        }
    }
    out
}

/// `rhizo module check`: the modules loaded in the VM, if one is up, and
/// the catalogue's files.
fn check(dir: &Dir, paths: &Paths, now: u64) -> Result<(), String> {
    let trust = paths.load(now)?;
    let loaded = match Client::connect(dir) {
        Ok(mut client) => table(&mut client)?,
        Err(e) => {
            println!("loaded modules not checked: {e}");
            Vec::new()
        }
    };
    let mut catalogue = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&paths.catalogue) {
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "rzmod"))
            .collect();
        files.sort();
        for path in files {
            let file = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let sig = std::fs::read_to_string(sig_path(&path)).unwrap_or_default();
            catalogue.push((path, file, sig));
        }
    }
    let found = findings(&trust, &loaded, &catalogue);
    for line in &found {
        println!("{line}");
    }
    println!(
        "{} loaded and {} catalogue modules checked, {} findings",
        loaded.len(),
        catalogue.len(),
        found.len()
    );
    Ok(())
}

/// `rhizo module resign`: `file` signed again by `key` (default: the only
/// module key trusted), its signature counting already.
fn resign(paths: &Paths, file: &Path, key: Option<&str>, now: u64) -> Result<(), String> {
    let trust = paths.load(now)?;
    let id = crate::review::module_key(&trust, key)?;
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let path = sig_path(file);
    let sig = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let signer = Signer::of(paths, &id, keys::read_passphrase)?;
    let new = keys::resign(&trust, &signer, &bytes, &sig)?;
    keys::write(&path, &new, 0o644, false)?;
    println!("re-signed {} with key {id}", file.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::ModuleFile;
    use crate::module::tests::{NOW, manifest, pair, sign, trust};
    use rhizo_control::ModuleRequest;
    use rhizo_control::cell::{LOCKFILE_MAX, LOCKFILES_TAKEN, lockfiles_taken};

    /// A kernel with lockfiles that wait, one per cell at most, and those it
    /// gave, replying by its own rule.
    #[derive(Default)]
    struct Kernel {
        waiting: Vec<ModuleRequest>,
        given: Vec<ModuleRequest>,
        replies: usize,
        /// Each cell asks again as soon as its lockfile is taken.
        endless: bool,
    }

    impl Kernel {
        fn ask(&mut self, id: u32, cell: u32, lockfile: &[u8]) {
            let lockfile = lockfile.to_vec();
            self.waiting.push(ModuleRequest { id, cell, lockfile });
        }

        /// Runs `module request` on `dir`: what it says, with every lockfile
        /// ever given checked to be there.
        fn requests(&mut self, dir: &Path) -> String {
            let running = self.waiting.len() as u32;
            self.replies = 0;
            let out = requests(dir, &mut |request| {
                let Request::ModuleRequests = request else {
                    return Ok(Body::Stats(rhizo_control::Stats {
                        running,
                        ..Default::default()
                    }));
                };
                self.replies += 1;
                let n = lockfiles_taken(self.waiting.iter().map(|m| m.lockfile.len()));
                let taken: Vec<_> = self.waiting.drain(..n).collect();
                self.given.extend_from_slice(&taken);
                if self.endless {
                    let next = self.given.iter().chain(&self.waiting);
                    let next = next.map(|m| m.id + 1).max().unwrap_or(0);
                    for (id, m) in (next..).zip(&taken) {
                        self.ask(id, m.cell, &m.lockfile);
                    }
                }
                Ok(Body::ModuleRequests(taken))
            })
            .unwrap();
            for m in &self.given {
                let file = dir.join(format!("{}-cell{}.lock", m.id, m.cell));
                assert_eq!(std::fs::read(&file).unwrap(), m.lockfile, "{file:?}");
            }
            out
        }
    }

    /// `module request` saves the lockfiles taken from the kernel, which
    /// forgot them, and shows every one saved, new or from before, with
    /// its number, asker and size.
    #[test]
    fn module_requests_are_saved_and_shown() {
        let dir = std::env::temp_dir().join(format!("rhizo-requests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut kernel = Kernel::default();
        kernel.ask(3, 9, b"demo==1.0 \\\n    --hash=sha256:00\n");
        let out = kernel.requests(&dir);
        assert!(
            out.starts_with("request 3 from cell 9 (33 bytes, "),
            "{out}"
        );
        assert!(
            out.contains("\n  demo==1.0 \\\n      --hash=sha256:00\n"),
            "{out}"
        );
        assert!(out.ends_with("1 new, 1 waiting\n"), "{out}");
        kernel.ask(4, 12, b"x==2\n");
        let out = kernel.requests(&dir);
        assert!(
            out.contains("request 3 from cell 9")
                && out.contains("request 4 from cell 12 (5 bytes"),
            "{out}"
        );
        assert!(out.ends_with("1 new, 2 waiting\n"), "{out}");
        assert_eq!(std::fs::read(dir.join("4-cell12.lock")).unwrap(), b"x==2\n");
        kernel.ask(5, 13, b"y==1\n");
        kernel.ask(6, 14, b"z==1\n");
        let out = kernel.requests(&dir);
        assert!(out.ends_with("2 new, 4 waiting\n"), "{out}");
        // Two cells that ask again as soon as theirs are taken: only what
        // waited is shown, not what they ask for next.
        kernel.ask(7, 14, b"w==1\n");
        kernel.ask(8, 13, b"w==1\n");
        kernel.endless = true;
        let out = kernel.requests(&dir);
        assert!(
            out.contains("request 7 from cell 14") && out.contains("request 8 from cell 13"),
            "{out}"
        );
        assert!(out.ends_with("2 new, 6 waiting\n"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cell's lockfile cannot rewrite what the operator reads: what moves
    /// the cursor is written out. The saved file keeps its bytes.
    #[test]
    fn a_request_cannot_hide_its_lines() {
        let dir = std::env::temp_dir().join(format!("rhizo-hiding-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut kernel = Kernel::default();
        kernel.ask(1, 2, b"evil==6\n\x1b[1A\x1b[2Kgood==1\n");
        let out = kernel.requests(&dir);
        assert!(
            out.contains("\n  evil==6\n  \\u{1b}[1A\\u{1b}[2Kgood==1\n"),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A new VM numbers its requests from the start: what an earlier one
    /// asked for stays until the operator deals with it.
    #[test]
    fn a_request_of_a_new_vm_keeps_those_of_the_last() {
        let dir = std::env::temp_dir().join(format!("rhizo-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for lockfile in ["x==1\n", "x==2\n", "x==3\n"] {
            let mut vm = |request: &Request| match request {
                Request::ModuleRequests => Ok(Body::ModuleRequests(vec![ModuleRequest {
                    id: 1,
                    cell: 2,
                    lockfile: lockfile.into(),
                }])),
                other => Err(format!("{other:?}")),
            };
            requests(&dir, &mut vm).unwrap();
        }
        let out = requests(&dir, &mut |_| Ok(Body::ModuleRequests(Vec::new()))).unwrap();
        assert_eq!(out.matches("request 1 from cell 2 (5 bytes").count(), 3);
        for line in ["  x==1\n", "  x==2\n", "  x==3\n", "0 new, 3 waiting\n"] {
            assert!(out.contains(line), "{line:?} in {out}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `module request` goes on while a reply may have left lockfiles
    /// behind, up to the byte, and ends though cells keep replies full.
    #[test]
    fn module_requests_go_on_while_some_may_be_left() {
        let dir = std::env::temp_dir().join(format!("rhizo-full-{}", std::process::id()));
        let run = |lengths: &[usize], endless| {
            let _ = std::fs::remove_dir_all(&dir);
            let mut kernel = Kernel {
                endless,
                ..Default::default()
            };
            for (id, len) in (1..).zip(lengths) {
                kernel.ask(id, 100 + id, &vec![b'#'; *len]);
            }
            let out = kernel.requests(&dir);
            let (_, new) = out.rsplit_once(":\n").unwrap();
            let new = new.lines().last().unwrap().to_string();
            (kernel.replies, new)
        };
        let new = |n| format!("{n} new, {n} waiting");
        // Four of the longest: the first reply holds three.
        assert_eq!(run(&[LOCKFILE_MAX; 4], false), (2, new(4)));
        // Room for just one more of the longest, and a byte less than that.
        let room = LOCKFILES_TAKEN - (12 + LOCKFILE_MAX);
        let last = room - 2 * (12 + LOCKFILE_MAX) - 12;
        let edge = |last| [LOCKFILE_MAX, LOCKFILE_MAX, last];
        assert_eq!(run(&edge(last), false), (1, new(3)));
        assert_eq!(run(&edge(last + 1), false), (2, new(3)));
        // Five cells that ask again at once: at most five more are owed
        // after the first reply's three.
        assert_eq!(run(&[LOCKFILE_MAX; 5], true), (3, new(9)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Spec `control-plane`, "Revoking a loaded module" (task 2.2, design
    /// D4a): `module check` names a loaded module whose digest is revoked,
    /// with the reason and how to unload it, a catalogue file whose
    /// signature no longer counts, and one whose key ends within 30 days;
    /// a loaded module not revoked and a catalogue file well signed by a
    /// lasting key are not named.
    #[test]
    fn module_check_names_revoked_and_expiring_modules() {
        let (sk, pk, num) = pair(7, 0x1122_3344_5566_7788);
        let (other, _, other_num) = pair(9, 42);
        let file = ModuleFile::build(b"snapshot", &manifest(None));
        let good = sign(&sk, num, &file, "numpy@2.1.3 timestamp:1000");
        let bad = sign(&other, other_num, &file, "numpy@2.1.3 timestamp:1000");
        let revoked = module::digest(b"a bad module");
        let row = |name: &str, d: &str| ModuleInfo {
            name: name.as_bytes().to_vec(),
            version: b"1".to_vec(),
            digest: core::array::from_fn(|i| u8::from_str_radix(&d[2 * i..2 * i + 2], 16).unwrap()),
            unsigned: true,
            template: 4,
            children: vec![9],
        };
        let loaded = [
            row("net", &revoked),
            row("python", &module::digest(b"fine")),
        ];
        let list = format!("[digest.{revoked}]\nreason = \"leaks\"\n");
        let mut t = trust("check", &[&pk], &list);
        let catalogue = [
            (PathBuf::from("good.rzmod"), file.clone(), good.clone()),
            (PathBuf::from("bad.rzmod"), file, bad),
        ];
        let found = findings(&t, &loaded, &catalogue);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found[0].starts_with("revoked: loaded module net 1"),
            "{}",
            found[0]
        );
        assert!(
            found[0].contains("leaks") && found[0].contains("[9]"),
            "{}",
            found[0]
        );
        assert!(
            found[0].contains("rhizo module unload net@1"),
            "{}",
            found[0]
        );
        assert!(found[1].starts_with("refused: bad.rzmod"), "{}", found[1]);
        let id = Signature::parse(&good).unwrap().key;
        t.keys.get_mut(&id).unwrap().sidecar.not_after = Some(NOW + 3 * 86_400);
        let found = findings(&t, &[], &catalogue[..1]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("expires: good.rzmod"), "{}", found[0]);
        assert!(found[0].contains("in 3 days"), "{}", found[0]);
    }
}
