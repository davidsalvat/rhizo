//! `rhizo module build` (task 3.2 of `add-cell-modules`, design D5, "How
//! `rhizo module build`, `review` and `approve` work"): one builder, or two
//! independent ones with `--twice`, install a lockfile through the package
//! proxy this command runs; the first is frozen and saved as an unsigned
//! module file whose manifest records the lockfile's and the installed
//! tree's digests. The host computes the tree's from the saved files, and
//! refuses a build whose warm-up changed any (change
//! `host-computes-tree-digest`).

use crate::client::Client;
use crate::module::{self, Contents, Manifest, ModuleFile, Toml, Value};
use crate::proxy::{Config, Lock, Proxy};
use crate::review;
use crate::screen;
use crate::state::Dir;
use crate::unfinished::Unfinished;
use rhizo_control::{Body, Egress, Message, Placement, Request, Run};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Instant;
use xtask::vmm::Vmm;

/// Where the lockfile is in a builder's files.
const LOCK: &str = "/build/lock.txt";
/// Most bytes of a line a builder prints.
const LINE_MAX: usize = 64 << 10;
/// The time `SOURCE_DATE_EPOCH` fixes: 1980-01-01, the first a wheel's zip
/// entries can hold.
const EPOCH: &str = "315532800";

/// What `rhizo module build` was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub lock: PathBuf,
    pub name: String,
    pub version: String,
    pub twice: bool,
    /// The modules imported as the warm-up.
    pub imports: Vec<String>,
    pub out: PathBuf,
    pub proxy: crate::proxy::Terms,
}

/// Where the host listens for what the guest reaches at `rule`'s address:
/// on QEMU's user network the gateway is the host's loopback, elsewhere
/// the tap device's host address is the guest's view too.
fn listen_address(rule: &rhizo_control::Rule, vmm: Vmm) -> SocketAddr {
    let ip = match vmm {
        Vmm::QemuVirt | Vmm::QemuMicrovm | Vmm::QemuQ35 => Ipv4Addr::LOCALHOST,
        Vmm::Firecracker | Vmm::CloudHypervisor => Ipv4Addr::from(rule.addr),
    };
    SocketAddr::from((ip, rule.lo))
}

/// The snapshot of `cell`, suspended or a template, kept in memory.
fn save(client: &mut Client, cell: u32) -> Result<Vec<u8>, String> {
    let (bytes, _) = crate::receive(client, |host| Request::Save {
        cell,
        host,
        track: false,
        since: None,
    })?;
    Ok(bytes)
}

/// The manifest of a module built from `lock` (its bytes) into a tree of
/// digest `tree`.
fn manifest(o: &Options, arch: &str, lock: &[u8], tree: &str) -> Result<Manifest, String> {
    let s = |v: &str| Value::Str(v.into());
    let mut doc = Toml::default();
    for (k, v) in [
        ("name", o.name.as_str()),
        ("version", o.version.as_str()),
        ("arch", arch),
        ("interface", "repl:python"),
        ("egress_request", "none"),
        ("builder", "rhizo_build.py"),
        ("tree_digest", tree),
    ] {
        doc.top.insert(k.into(), s(v));
    }
    doc.top
        .insert("lockfile_digest".into(), s(&module::digest(lock)));
    if !o.imports.is_empty() {
        doc.top.insert("warm_up".into(), s(&o.imports.join(",")));
    }
    doc.top
        .insert("builds".into(), Value::Int(if o.twice { 2 } else { 1 }));
    Manifest::new(doc)
}

/// Starts a builder for `url`, its output watched: its cell and the
/// identifier its output comes with.
fn start(
    client: &mut Client,
    egress: &Egress,
    o: &Options,
    lock: &[u8],
    url: &str,
) -> Result<(u32, u32), String> {
    let mut argv = vec!["/usr/bin/python3", "/app/rhizo_build.py", url];
    argv.extend(o.imports.iter().map(String::as_str));
    let request = Request::Run(Run {
        image: b"cpython".to_vec(),
        files_from: b"cpython-files".to_vec(),
        argv: argv.iter().map(|a| a.as_bytes().to_vec()).collect(),
        envp: [
            format!("SOURCE_DATE_EPOCH={EPOCH}"),
            "PYTHONHASHSEED=0".into(),
        ]
        .map(String::into_bytes)
        .to_vec(),
        files: vec![(LOCK.as_bytes().to_vec(), lock.to_vec())],
        placement: Placement {
            label: b"builder".to_vec(),
            egress: egress.clone(),
            ..Placement::root()
        },
        watch: true,
        builder: true,
        ..Run::default()
    });
    let reply = client.call(&request)?;
    match reply.body {
        Body::Cell(id) => Ok((id, reply.id)),
        other => Err(format!("unexpected reply {other:?}")),
    }
}

/// Reads builder `id`'s output (watched as `watch`), shown with `tag`
/// unless it is `None`, until it prints `end`: an error once `deadline`
/// passed, or if it prints a line longer than [`LINE_MAX`].
pub fn until(
    client: &mut Client,
    id: u32,
    watch: u32,
    tag: Option<&str>,
    end: &str,
    deadline: Option<Instant>,
) -> Result<(), String> {
    let (mut partial, mut last) = (Vec::new(), String::new());
    loop {
        if let Some(deadline) = deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("builder {id} took too long before `{end}`: {last}"));
            }
            client.wait_at_most(Some(left))?;
        }
        let next = match client.next() {
            // The deadline passed: the next turn says so.
            Err(_) if deadline.is_some_and(|d| d <= Instant::now()) => continue,
            next => next?,
        };
        match next {
            (w, Message::Output { data, .. }) if w == watch => {
                partial.extend_from_slice(&data);
                while let Some(at) = partial.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = partial.drain(..=at).collect();
                    let line = String::from_utf8_lossy(&line).trim_end().to_string();
                    if let Some(tag) = tag {
                        let line = crate::shown(line.as_bytes());
                        println!(
                            "{}",
                            screen::line(Some(&format!("[{tag}]")), &line, screen::stdout())
                        );
                    }
                    if line == end {
                        return client.wait_at_most(None);
                    }
                    last = line;
                }
                if partial.len() > LINE_MAX {
                    return Err(format!("builder {id} prints a line over {LINE_MAX} bytes"));
                }
            }
            (w, Message::Ended { .. }) if w == watch => {
                return Err(format!("builder {id} ended before `{end}`: {last}"));
            }
            (w, Message::Failed { error, .. }) if w == watch => {
                return Err(format!("builder {id}: {}", error.as_str()));
            }
            _ => {}
        }
    }
}

/// Where the module file goes: `out/<name>-<version>.rzmod`.
pub fn file_name(out: &Path, name: &str, version: &str) -> PathBuf {
    out.join(format!("{name}-{version}.rzmod"))
}

pub fn build(dir: &Dir, o: &Options) -> Result<(), String> {
    let lock =
        std::fs::read(&o.lock).map_err(|e| format!("cannot read {}: {e}", o.lock.display()))?;
    let pins = std::str::from_utf8(&lock)
        .map_err(|_| "the lockfile is not UTF-8".to_string())
        .and_then(Lock::parse)
        .map_err(|e| format!("{}: {e}", o.lock.display()))?;
    let mut client = Client::connect(dir)?;
    let index = crate::index_rules(&client, "module build")?;
    let vmm = Vmm::parse(&client.info.vmm)?;
    // Every builder's domain goes, whatever happens.
    let builders = Unfinished::new(dir);
    let config = Config::load()?;
    let build_time = config.build_time;
    let proxy = Proxy::start(
        config,
        listen_address(&index[0], vmm),
        &dir.0.join("proxy"),
        &crate::audit::dir(&dir.0),
        o.proxy,
    )
    .map_err(|e| format!("module build: the package proxy: {e}"))?;
    if let Some(accepted) = proxy.accepted() {
        screen::say(accepted);
    }
    let arch = client.info.arch.clone();
    let guest = &index[0];
    let at = format!("{}:{}", Ipv4Addr::from(guest.addr), guest.lo);
    let egress = Egress::Rules(index.clone());
    let mut module: Option<(Vec<u8>, String)> = None;
    for n in 1..=if o.twice { 2 } else { 1 } {
        let tag = format!("builder {n}");
        let deadline = Some(Instant::now() + build_time);
        let token = proxy.register(&format!("{}-{} {tag}", o.name, o.version), pins.clone())?;
        let url = format!("http://{at}/{token}/simple/");
        let started = builders.start(|| start(&mut client, &egress, o, &lock, &url));
        // Its files once it installed, before any code of the packages
        // runs: it waits for its token to die, so it is suspended first
        // (`end` below fails if the token died before, of old age).
        // This save holds the token: it is never written, and dropped here.
        let ready = started.and_then(|(id, watch)| {
            until(&mut client, id, watch, Some(&tag), "ready", deadline)?;
            client.call(&Request::Suspend(id))?;
            let mut files = review::snapshot_files(&save(&mut client, id)?, &arch)?;
            Ok((id, watch, review::contents(&mut files)?))
        });
        // Its token dies once it is ready, or failed (design D5).
        let ended = proxy.end(&token);
        let (id, watch, installed) = match (ready, &ended) {
            // A builder whose proxy failed says only that nobody answers.
            (Err(e), Err(why)) => return Err(format!("{e}; {why}")),
            (ready, _) => ready?,
        };
        ended?;
        // Resumed it is no builder: its warm-up has no network.
        client.call(&Request::Resume(id))?;
        until(&mut client, id, watch, Some(&tag), "warm", deadline)?;
        client.call(&Request::Freeze(id))?;
        let snapshot = save(&mut client, id)?;
        let mut files = review::snapshot_files(&snapshot, &arch)?;
        let changed = review::changed(&installed, &review::contents(&mut files)?);
        if !changed.is_empty() {
            return Err(format!(
                "{tag}: its warm-up changed files: {}; nothing written",
                changed.join(", ")
            ));
        }
        let tree = review::tree_digest(&mut files)?;
        screen::say(&format!("{tag}: cell {id}, tree {tree}"));
        match &module {
            None => module = Some((snapshot, tree)),
            Some((_, first)) if *first != tree => {
                return Err(format!(
                    "the two builds differ: tree {first} and tree {tree}; nothing written"
                ));
            }
            Some(_) => {}
        }
    }
    let (snapshot, tree) = module.expect("one build at least");
    let manifest = manifest(o, &arch, &lock, &tree)?;
    let file = file_name(&o.out, &o.name, &o.version);
    let bytes = ModuleFile::build(&Contents::Snapshot(&snapshot), &manifest);
    crate::private::write(&file, &bytes)?;
    println!(
        "built {} ({} bytes, tree {tree}, {}), unsigned: review it with `rhizo module review`",
        file.display(),
        bytes.len(),
        if o.twice { "2 builds equal" } else { "1 build" }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn built_manifests_record_the_build() {
        let o = Options {
            lock: "lock.txt".into(),
            name: "demo".into(),
            version: "1.0".into(),
            twice: true,
            imports: vec!["demo".into(), "json".into()],
            out: ".".into(),
            proxy: crate::proxy::Terms::default(),
        };
        let tree = "ab".repeat(32);
        let m = manifest(&o, "x86_64", b"demo==1.0 --hash=sha256:00\n", &tree).unwrap();
        let text = m.doc.encode();
        let back = ModuleFile::parse(&ModuleFile::build(&Contents::Snapshot(b"snapshot"), &m))
            .unwrap()
            .manifest;
        assert_eq!(back, m);
        for line in [
            "name = \"demo\"",
            "version = \"1.0\"",
            "arch = \"x86_64\"",
            "interface = \"repl:python\"",
            "egress_request = \"none\"",
            "warm_up = \"demo,json\"",
            "builds = 2",
            &format!("tree_digest = \"{tree}\""),
            &format!(
                "lockfile_digest = \"{}\"",
                module::digest(b"demo==1.0 --hash=sha256:00\n")
            ),
        ] {
            assert!(text.lines().any(|l| l == line), "{line} in {text}");
        }
        let one = manifest(
            &Options {
                twice: false,
                imports: Vec::new(),
                ..o
            },
            "x86_64",
            b"",
            &tree,
        )
        .unwrap()
        .doc
        .encode();
        assert!(one.contains("builds = 1") && !one.contains("warm_up"));
    }

    /// A builder that prints a line without end, or nothing at all, ends the
    /// wait.
    #[test]
    fn a_builder_is_not_waited_for_without_bound() {
        use std::io::{Read, Write};
        let wait = |line: Option<usize>, time: Duration| {
            let dir = Dir(std::env::temp_dir().join(format!(
                "rhizo-until-{}-{}",
                line.is_some(),
                std::process::id()
            )));
            let _ = std::fs::remove_dir_all(&dir.0);
            std::fs::create_dir_all(&dir.0).unwrap();
            let info = "pid=1\nvmm_pid=1\nvmm=fake\narch=x86_64\nmemory_mib=1\ncpus=1\nboot_ms=1\n";
            let info = format!("{info}protocol={}\n", rhizo_control::VERSION);
            crate::state::Info::decode(&info)
                .unwrap()
                .write(&dir)
                .unwrap();
            let vm = std::os::unix::net::UnixListener::bind(dir.socket()).unwrap();
            let mut client = Client::connect(&dir).unwrap();
            let (mut kernel, _) = vm.accept().unwrap();
            let printing = std::thread::spawn(move || {
                let output = Message::Output {
                    cell: 7,
                    data: vec![b'x'; 1000],
                };
                let output = output.encode(3);
                for _ in 0..line.unwrap_or(0) / 1000 {
                    if kernel.write_all(&output).is_err() {
                        return;
                    }
                }
                let _ = kernel.read(&mut [0]);
            });
            let deadline = Some(Instant::now() + time);
            let e = until(&mut client, 7, 3, None, "ready", deadline).unwrap_err();
            drop(client);
            printing.join().unwrap();
            let _ = std::fs::remove_dir_all(&dir.0);
            e
        };
        let e = wait(Some(4 * LINE_MAX), Duration::from_secs(60));
        assert!(e.contains("a line over"), "{e}");
        let e = wait(None, Duration::from_millis(100));
        assert!(e.contains("took too long before `ready`"), "{e}");
    }

    #[test]
    fn the_proxy_listens_where_the_guest_reaches_the_host() {
        let rule = rhizo_control::Rule {
            proto: rhizo_control::Proto::Tcp,
            addr: [172, 16, 0, 1],
            prefix: 32,
            lo: 3141,
            hi: 3141,
            opens: false,
        };
        assert_eq!(
            listen_address(&rule, Vmm::QemuMicrovm),
            "127.0.0.1:3141".parse().unwrap()
        );
        assert_eq!(
            listen_address(&rule, Vmm::Firecracker),
            "172.16.0.1:3141".parse().unwrap()
        );
    }
}
