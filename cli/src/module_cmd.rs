//! `rhizo module` (task 2.2 of `add-cell-modules`, design D4 and D4a):
//! loading verified module files into the kernel's module table, listing
//! and unloading them, checking loaded and catalogue modules against the
//! trust directory, and signing a catalogue file again.

use crate::args::Module;
use crate::client::Client;
use crate::keys::{self, Paths, Signer};
use crate::module::{self, Signature, Trust, Value};
use crate::state::Dir;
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
            print!("{}", crate::review::review(&file)?);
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
/// forgot them. Returns how many. Cells that keep asking do not keep it
/// going: a cell has one waiting at most, so no more waited at the first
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
            let path = saved.join(format!("{}-cell{}.lock", m.id, m.cell));
            std::fs::write(&path, &m.lockfile).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        new += taken.len();
        if taken.is_empty() {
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
        out += &format!(
            "request {id} from cell {cell} ({} bytes, {}):\n",
            text.len(),
            path.display()
        );
        for line in String::from_utf8_lossy(&text).lines() {
            out += &format!("  {line}\n");
        }
    }
    out += &format!("{new} new, {} waiting\n", files.len());
    Ok(out)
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
        String::from_utf8_lossy(&m.name),
        String::from_utf8_lossy(&m.version),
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
    println!(
        "loaded module {name} {version}{} as template {template} (digest {}...)",
        if a.unsigned { ", unsigned" } else { "" },
        &module::digest_text(&a.digest)[..16]
    );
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
    println!("unloaded module {name} {version}");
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
                String::from_utf8_lossy(&m.name),
                String::from_utf8_lossy(&m.version),
                &d[..16],
                m.children,
                String::from_utf8_lossy(&m.name),
                String::from_utf8_lossy(&m.version),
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

    /// `module request` saves the lockfiles taken from the kernel, which
    /// forgot them, and shows every one saved, new or from before, with
    /// its number, asker and size.
    #[test]
    fn module_requests_are_saved_and_shown() {
        let dir = std::env::temp_dir().join(format!("rhizo-requests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ask = |id, cell, text: &str| ModuleRequest {
            id,
            cell,
            lockfile: text.as_bytes().to_vec(),
        };
        // A kernel that holds `waiting` and replies with one at a time.
        let kernel = |waiting: &[ModuleRequest]| {
            let mut waiting = std::collections::VecDeque::from(waiting.to_vec());
            move |request: &Request| {
                Ok(match request {
                    Request::Stats => Body::Stats(rhizo_control::Stats {
                        running: 2,
                        ..Default::default()
                    }),
                    _ => Body::ModuleRequests(waiting.pop_front().into_iter().collect()),
                })
            }
        };
        let first = [ask(3, 9, "demo==1.0 \\\n    --hash=sha256:00\n")];
        let out = requests(&dir, &mut kernel(&first)).unwrap();
        assert!(
            out.starts_with("request 3 from cell 9 (33 bytes, "),
            "{out}"
        );
        assert!(
            out.contains("\n  demo==1.0 \\\n      --hash=sha256:00\n"),
            "{out}"
        );
        assert!(out.ends_with("1 new, 1 waiting\n"), "{out}");
        let out = requests(&dir, &mut kernel(&[ask(4, 12, "x==2\n")])).unwrap();
        assert!(
            out.contains("request 3 from cell 9")
                && out.contains("request 4 from cell 12 (5 bytes"),
            "{out}"
        );
        assert!(out.ends_with("1 new, 2 waiting\n"), "{out}");
        assert_eq!(std::fs::read(dir.join("4-cell12.lock")).unwrap(), b"x==2\n");
        // Every reply is taken, not only the first.
        let two = [ask(5, 13, "y==1\n"), ask(6, 14, "z==1\n")];
        let out = requests(&dir, &mut kernel(&two)).unwrap();
        assert!(out.ends_with("2 new, 4 waiting\n"), "{out}");
        // Two cells that ask again as soon as theirs are taken: it ends,
        // with what waited at the first reply.
        let endless: Vec<_> = (7..1000).map(|id| ask(id, 13 + id % 2, "w==1\n")).collect();
        let out = requests(&dir, &mut kernel(&endless)).unwrap();
        assert!(
            out.contains("request 7 from cell 14") && out.contains("request 8 from cell 13"),
            "{out}"
        );
        assert!(out.ends_with("3 new, 7 waiting\n"), "{out}");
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
