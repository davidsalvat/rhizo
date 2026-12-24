//! `rhizo module build` (task 3.2 of `add-cell-modules`, design D5, "How
//! `rhizo module build`, `review` and `approve` work"): one builder, or two
//! independent ones with `--twice`, install a lockfile through the package
//! proxy this command runs, and end. The unsigned module file holds the
//! lockfile and the wheels they installed, with a manifest that records the
//! lockfile's and the installed tree's digests, the latter computed by the
//! host from the saved files. Before it is written it is loaded once, and
//! refused if its warm-up changes any file (change `warm-up-at-load`).

use crate::chat;
use crate::client::Client;
use crate::module::{self, Contents, Manifest, ModuleFile, Table, Toml, Value};
use crate::proxy::{Config, Lock, Pin, Proxy};
use crate::review;
use crate::screen;
use crate::state::Dir;
use crate::unfinished::Unfinished;
use rhizo_control::{
    Body, Budgets, Egress, Limits, MAX_PAYLOAD, Message, OnDeadline, Placement, Request, Run,
};
use std::collections::BTreeSet;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use xtask::vmm::Vmm;

/// Where the lockfile is in a builder's files.
const LOCK: &str = "/build/lock.txt";
/// Most bytes of a line a builder prints.
const LINE_MAX: usize = 64 << 10;
/// The time `SOURCE_DATE_EPOCH` fixes: 1980-01-01, the first a wheel's zip
/// entries can hold.
const EPOCH: &str = "315532800";
/// Bytes of a wheel one request writes: its path fits beside them.
const PART: usize = MAX_PAYLOAD - 4096;
/// How much later than this process the kernel ends a cell that takes too
/// long: it is there for when this process is gone.
const GRACE: Duration = Duration::from_secs(10);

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
/// digest `tree` by the interpreter `python`. Its least limits are those
/// `rhizo chat` gives its own module, so that an `add` that asks for none
/// makes a cell that can answer.
fn manifest(
    o: &Options,
    arch: &str,
    lock: &[u8],
    tree: &str,
    python: &str,
) -> Result<Manifest, String> {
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
        ("contents", "wheels"),
        ("python", python),
    ] {
        doc.top.insert(k.into(), s(v));
    }
    doc.top
        .insert("lockfile_digest".into(), s(&module::digest(lock)));
    if !o.imports.is_empty() {
        doc.top.insert("warm_up".into(), s(&o.imports.join(",")));
    }
    doc.tables.insert(
        "min_limits".into(),
        Table::from([
            ("memory".to_string(), Value::Int(chat::PYTHON_MEMORY)),
            ("cpu".to_string(), s("unlimited")),
            (
                "sockets".to_string(),
                Value::Int(chat::PYTHON_SOCKETS.into()),
            ),
        ]),
    );
    Manifest::new(doc)
}

/// Starts a cell that runs `rhizo_build.py` with `args` on `lock`, its
/// output watched: its number and the identifier its output comes with.
/// With `index` it is a builder, whose egress that is; without, it reaches
/// nothing.
fn start(
    client: &mut Client,
    index: Option<&Egress>,
    args: &[&str],
    lock: &[u8],
) -> Result<(u32, u32), String> {
    let mut argv = vec!["/usr/bin/python3", "/app/rhizo_build.py"];
    argv.extend(args);
    let label: &[u8] = if index.is_some() {
        b"builder"
    } else {
        b"module"
    };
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
            label: label.to_vec(),
            egress: index.cloned().unwrap_or_default(),
            ..Placement::root()
        },
        watch: true,
        builder: index.is_some(),
        ..Run::default()
    });
    let reply = client.call(&request)?;
    match reply.body {
        Body::Cell(id) => Ok((id, reply.id)),
        other => Err(format!("unexpected reply {other:?}")),
    }
}

/// Gives cell `id` its `limits` and has the kernel kill it [`GRACE`] after
/// `deadline`, whatever becomes of this process.
fn bound(client: &mut Client, id: u32, limits: Limits, deadline: Instant) -> Result<(), String> {
    let left = deadline.saturating_duration_since(Instant::now()) + GRACE;
    let left = u64::try_from(left.as_nanos()).unwrap_or(u64::MAX);
    let budgets = Budgets {
        deadline: Some(Some((left, OnDeadline::Kill))),
        ..Budgets::NONE
    };
    let request = Request::Limits {
        cell: id,
        limits,
        budgets,
    };
    client.call(&request).map(drop)
}

/// A module's memory in the making (change `warm-up-at-load`, design D2):
/// a cell that installed wheels the host wrote and has imported nothing.
pub struct Installed {
    pub id: u32,
    watch: u32,
    /// The digest of the installed tree, on the cell's word: its script and
    /// interpreter are the VM's own, and no code of a package has run.
    pub tree: String,
    /// Its interpreter's version.
    pub python: String,
}

/// Installs `lock`'s `wheels`, one for each pin in the order of their names,
/// in a cell of its own that reaches nothing and will import `imports`. All
/// it does until it is frozen ends at `deadline`, in the memory it is given.
pub fn install(
    client: &mut Client,
    cells: &Unfinished,
    (lock, wheels): (&[u8], &[&[u8]]),
    imports: &[&str],
    deadline: Instant,
) -> Result<Installed, String> {
    // A quarter of what is free now stays for other cells, until the rule for
    // cells without a limit (change `finite-default-limits`) does better.
    let Body::Stats(stats) = client.call(&Request::Stats)?.body else {
        return Err("unexpected reply to stats".into());
    };
    let size: u64 = wheels.iter().map(|w| w.len() as u64).sum();
    let limits = Limits {
        memory: stats.memory_free / 4 * 3,
        ..Limits::NONE
    };
    if size > limits.memory {
        return Err(format!(
            "its wheels take {size} bytes, and it may take {} of the {} the VM has free",
            limits.memory, stats.memory_free
        ));
    }
    let args = [&["load"], imports].concat();
    let (id, watch) = cells.start(|| start(client, None, &args, lock))?;
    bound(client, id, limits, deadline)?;
    let line =
        |client: &mut Client, end| until(client, id, watch, Some("load"), end, Some(deadline));
    let python = line(client, "python ")?["python ".len()..].to_string();
    let mut write = |name: String, data: &[u8]| {
        if deadline <= Instant::now() {
            return Err(format!("cell {id} took too long to take its wheels"));
        }
        let request = Request::WriteFile {
            cell: id,
            path: format!("/build/wheels/{name}").into_bytes(),
            data: data.to_vec(),
        };
        let written = client.call(&request).map(drop);
        written.map_err(|e| format!("cannot write its wheels into cell {id}: {e}"))
    };
    for (n, wheel) in wheels.iter().enumerate() {
        for (part, data) in wheel.chunks(PART).enumerate() {
            write(format!("{n}-{part}"), data)?;
        }
    }
    write("all".into(), &[])?;
    let tree = line(client, "tree ")?["tree ".len()..].to_string();
    Ok(Installed {
        id,
        watch,
        tree,
        python,
    })
}

/// Does `work`, which a cell does until the time it is given: `deadline` from
/// now. An error once that passed names the option that gives more.
pub fn in_time<T>(
    deadline: Duration,
    work: impl FnOnce(Instant) -> Result<T, String>,
) -> Result<T, String> {
    let end = Instant::now() + deadline;
    work(end).map_err(|e| match end <= Instant::now() {
        true => format!("not done in {deadline:?} (`--deadline` gives it more): {e}"),
        false => e,
    })
}

/// The files that `what` installs, listed for people: a cell of the running
/// VM installs them within `deadline` and imports nothing. Refused unless
/// their tree is `tree`.
pub fn files(
    dir: &Dir,
    what: (&[u8], &[&[u8]]),
    tree: Option<&str>,
    deadline: Duration,
) -> Result<String, String> {
    let mut client = Client::connect(dir)?;
    let cells = Unfinished::new(dir);
    let cell = in_time(deadline, |end| install(&mut client, &cells, what, &[], end))?;
    client.call(&Request::Suspend(cell.id))?;
    let arch = client.info.arch.clone();
    let mut files = review::snapshot_files(&save(&mut client, cell.id)?, &arch)?;
    let its = review::tree_digest(&mut files)?;
    if tree != Some(its.as_str()) {
        return Err(format!(
            "its wheels give tree {its} here (Python {}), not the one its manifest names",
            crate::shown(cell.python.as_bytes())
        ));
    }
    review::installed(&mut files)
}

/// Has `cell` import its packages, and freezes it as the module's template.
pub fn import(client: &mut Client, cell: &Installed, deadline: Instant) -> Result<(), String> {
    client.call(&Request::WriteFile {
        cell: cell.id,
        path: b"/build/wheels/import".to_vec(),
        data: Vec::new(),
    })?;
    let deadline = Some(deadline);
    until(client, cell.id, cell.watch, Some("load"), "warm", deadline)?;
    client.call(&Request::Freeze(cell.id))?;
    // Its bounds were for making it: an add's come from the policy.
    client
        .call(&Request::Limits {
            cell: cell.id,
            limits: Limits::NONE,
            budgets: Budgets {
                deadline: Some(None),
                ..Budgets::NONE
            },
        })
        .map(drop)
}

/// Reads cell `id`'s output (watched as `watch`), shown with `tag`
/// unless it is `None`, until it prints the line `end`, or one that begins
/// so if it ends in a space: that line. An error once `deadline` passed, or
/// if it prints a line longer than [`LINE_MAX`].
pub fn until(
    client: &mut Client,
    id: u32,
    watch: u32,
    tag: Option<&str>,
    end: &str,
    deadline: Option<Instant>,
) -> Result<String, String> {
    let (mut partial, mut last) = (Vec::new(), String::new());
    loop {
        if let Some(deadline) = deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("cell {id} took too long before `{end}`: {last}"));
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
                    if line == end || end.ends_with(' ') && line.starts_with(end) {
                        return client.wait_at_most(None).map(|()| line);
                    }
                    last = line;
                }
                if partial.len() > LINE_MAX {
                    return Err(format!("cell {id} prints a line over {LINE_MAX} bytes"));
                }
            }
            (w, Message::Ended { .. }) if w == watch => {
                return Err(format!("cell {id} ended before `{end}`: {last}"));
            }
            (w, Message::Failed { error, .. }) if w == watch => {
                return Err(format!("cell {id}: {}", error.as_str()));
            }
            _ => {}
        }
    }
}

/// Where the module file goes: `out/<name>-<version>.rzmod`.
pub fn file_name(out: &Path, name: &str, version: &str) -> PathBuf {
    out.join(format!("{name}-{version}.rzmod"))
}

/// The wheel the package proxy `served` for each of `pins`, from its
/// `cache`. Their hashes are checked with the module file.
fn wheels(
    pins: &Lock,
    served: &BTreeSet<(String, String)>,
    cache: &Path,
    max: u64,
) -> Result<Vec<Vec<u8>>, String> {
    let wheel = |(name, pin): (&String, &Pin)| {
        let mut its = served.iter().filter(|(_, sha)| pin.hashes.contains(sha));
        let (Some((_, sha)), None) = (its.next(), its.next()) else {
            return Err(format!("{name}: the proxy did not serve one file"));
        };
        // The proxy's process writes there: no link of its making is
        // followed, and nothing but a file is read.
        let read = || {
            let mut open = std::fs::OpenOptions::new();
            open.read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            let file = open.open(cache.join(sha))?;
            if !file.metadata()?.is_file() {
                return Err(std::io::Error::other("not a file"));
            }
            let mut bytes = Vec::new();
            file.take(max).read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        read().map_err(|e| format!("{name}: the proxy's cache, {sha}: {e}"))
    };
    pins.pins.iter().map(wheel).collect()
}

/// Loads what was built once, as `rhizo module load` will, and ends it:
/// refused if it gives another tree than `tree`, or if its import changes
/// files. Without packages to import none of their code runs, so nothing is
/// saved again to compare. The interpreter's version.
fn try_load(
    client: &mut Client,
    cells: &Unfinished,
    what: (&[u8], &[&[u8]]),
    o: &Options,
    tree: &str,
    deadline: Instant,
) -> Result<String, String> {
    let imports: Vec<&str> = o.imports.iter().map(String::as_str).collect();
    let cell = install(client, cells, what, &imports, deadline)?;
    let arch = client.info.arch.clone();
    client.call(&Request::Suspend(cell.id))?;
    let mut files = review::snapshot_files(&save(client, cell.id)?, &arch)?;
    for its in [&cell.tree, &review::tree_digest(&mut files)?] {
        if its != tree {
            return Err(format!("it gives tree {its}, the builder gave {tree}"));
        }
    }
    let before = (!imports.is_empty())
        .then(|| review::contents(&mut files))
        .transpose()?;
    client.call(&Request::Resume(cell.id))?;
    import(client, &cell, deadline)?;
    if let Some(before) = before {
        let mut files = review::snapshot_files(&save(client, cell.id)?, &arch)?;
        let changed = review::changed(&before, &review::contents(&mut files)?);
        if !changed.is_empty() {
            return Err(format!("its warm-up changed files: {}", changed.join(", ")));
        }
    }
    cells.end(client, cell.id)?;
    Ok(cell.python)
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
    // Every cell's domain goes, whatever happens.
    let cells = Unfinished::new(dir);
    let config = Config::load()?;
    let (build_time, max_file) = (config.build_time, config.max_file);
    let proxy_dir = dir.0.join("proxy");
    let proxy = Proxy::start(
        config,
        listen_address(&index[0], vmm),
        &proxy_dir,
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
    let mut built: Option<(BTreeSet<(String, String)>, String)> = None;
    for n in 1..=if o.twice { 2 } else { 1 } {
        let tag = format!("builder {n}");
        let deadline = Instant::now() + build_time;
        let token = proxy.register(&format!("{}-{} {tag}", o.name, o.version), pins.clone())?;
        let url = format!("http://{at}/{token}/simple/");
        let started = cells.start(|| start(&mut client, Some(&egress), &[&url], &lock));
        // Its files once it installed. It ends here: no package is imported
        // in a cell that had a network. This save holds the token: it is
        // never written, and dropped here.
        let ready = started.and_then(|(id, watch)| {
            bound(&mut client, id, Limits::NONE, deadline)?;
            until(&mut client, id, watch, Some(&tag), "ready", Some(deadline))?;
            client.call(&Request::Suspend(id))?;
            let mut files = review::snapshot_files(&save(&mut client, id)?, &arch)?;
            cells.end(&mut client, id)?;
            Ok((id, review::tree_digest(&mut files)?))
        });
        // Its token dies with it (design D5 of `add-cell-modules`).
        let ended = proxy.end(&token);
        let (id, tree) = match (ready, &ended) {
            // A builder whose proxy failed says only that nobody answers.
            (Err(e), Err(why)) => return Err(format!("{e}; {why}")),
            (ready, _) => ready?,
        };
        let served = ended?.files;
        screen::say(&format!("{tag}: cell {id}, tree {tree}"));
        match &built {
            None => built = Some((served, tree)),
            Some((_, first)) if *first != tree => {
                return Err(format!(
                    "the two builds differ: tree {first} and tree {tree}; nothing written"
                ));
            }
            Some(_) => {}
        }
    }
    let (served, tree) = built.expect("one build at least");
    let wheels = wheels(&pins, &served, &proxy_dir.join("cache/sha256"), max_file)?;
    let wheels: Vec<&[u8]> = wheels.iter().map(Vec::as_slice).collect();
    let deadline = Instant::now() + build_time;
    let python = try_load(&mut client, &cells, (&lock, &wheels), o, &tree, deadline)
        .map_err(|e| format!("it does not load: {e}; nothing written"))?;
    let contents = Contents::Wheels {
        lock: &lock,
        wheels,
    };
    let bytes = ModuleFile::build(&contents, &manifest(o, &arch, &lock, &tree, &python)?);
    // As every command that reads it will: each wheel is its pin's.
    ModuleFile::parse(&bytes)?;
    let file = file_name(&o.out, &o.name, &o.version);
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
        let lock = format!("demo==1.0 --hash=sha256:{}\n", module::sha256(b"wheel"));
        let lock = lock.as_bytes();
        let m = manifest(&o, "x86_64", lock, &tree, "3.13.5").unwrap();
        let text = m.doc.encode();
        let wheels = vec![&b"wheel"[..]];
        let back = ModuleFile::parse(&ModuleFile::build(&Contents::Wheels { lock, wheels }, &m))
            .unwrap()
            .manifest;
        assert_eq!(back, m);
        assert!(
            text.ends_with("\n[min_limits]\ncpu = \"unlimited\"\nmemory = 33554432\nsockets = 2\n"),
            "{text}"
        );
        for line in [
            "name = \"demo\"",
            "version = \"1.0\"",
            "arch = \"x86_64\"",
            "interface = \"repl:python\"",
            "egress_request = \"none\"",
            "warm_up = \"demo,json\"",
            "contents = \"wheels\"",
            "python = \"3.13.5\"",
            &format!("tree_digest = \"{tree}\""),
            &format!("lockfile_digest = \"{}\"", module::digest(lock)),
        ] {
            assert!(text.lines().any(|l| l == line), "{line} in {text}");
        }
        // How often it was built is nobody's to check, and would make two
        // equal modules differ.
        let once = Options { twice: false, ..o };
        assert_eq!(manifest(&once, "x86_64", lock, &tree, "3.13.5").unwrap(), m);
        let plain = Options {
            imports: Vec::new(),
            ..once
        };
        let plain = manifest(&plain, "x86_64", lock, &tree, "3.13.5").unwrap();
        assert!(!plain.doc.encode().contains("warm_up"));
    }

    /// The state directory `name` of a VM that is not there.
    fn state(name: &str) -> Dir {
        let dir = Dir(std::env::temp_dir().join(format!("rhizo-{name}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();
        let info = "pid=1\nvmm_pid=1\nvmm=fake\narch=x86_64\nmemory_mib=1\ncpus=1\nboot_ms=1\n";
        let info = format!("{info}protocol={}\n", rhizo_control::VERSION);
        crate::state::Info::decode(&info)
            .unwrap()
            .write(&dir)
            .unwrap();
        dir
    }

    /// What a load did against a kernel whose cell 7 prints `tree` for the
    /// wheels and ends at once, with `free` bytes of memory and room for
    /// `room` writes: the load's result, and what the kernel was asked.
    fn against(
        name: &str,
        free: u64,
        room: usize,
        wheel: &[u8],
    ) -> (Result<(), String>, Vec<String>) {
        use rhizo_control::{Decoder, Error, Item, State, Stats};
        use std::io::Write;
        use std::sync::{Arc, Mutex};
        let dir = state(name);
        let vm = std::os::unix::net::UnixListener::bind(dir.socket()).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        std::thread::spawn(move || {
            // The load's connection, then the one its cells are ended on.
            for stream in vm.incoming() {
                let (mut stream, log) = (stream.unwrap(), Arc::clone(&log));
                std::thread::spawn(move || {
                    let (mut decoder, mut writes) = (Decoder::any_version(), 0);
                    let read = std::io::BufReader::new(stream.try_clone().unwrap());
                    for byte in read.bytes().map_while(Result::ok) {
                        let Some(Item::Frame(frame)) = decoder.push(byte) else {
                            continue;
                        };
                        let mut say = |id, m: Message| stream.write_all(&m.encode(id)).unwrap();
                        let print = |text: &str| Message::Output {
                            cell: 7,
                            data: text.into(),
                        };
                        let (what, body) = match Request::decode(&frame).unwrap() {
                            Request::Stats => (
                                "stats".into(),
                                Body::Stats(Stats {
                                    memory_free: free,
                                    ..Stats::default()
                                }),
                            ),
                            Request::Run(run) => {
                                assert_eq!(
                                    (run.placement.egress, run.builder),
                                    (Egress::None, false)
                                );
                                ("run".into(), Body::Cell(7))
                            }
                            Request::WriteFile { path, data, .. } => {
                                writes += 1;
                                let path = String::from_utf8(path).unwrap();
                                (format!("{path} {}", data.len()), Body::None)
                            }
                            Request::Limits {
                                limits, budgets, ..
                            } => {
                                assert_eq!(limits.memory, free / 4 * 3);
                                // Whatever becomes of `rhizo`.
                                let by = budgets.deadline.unwrap().unwrap();
                                assert!(by.0 <= 70_000_000_000 && by.1 == OnDeadline::Kill);
                                ("limits".into(), Body::None)
                            }
                            Request::Kill(id) => (format!("kill {id}"), Body::None),
                            other => panic!("{other:?}"),
                        };
                        log.lock().unwrap().push(what.clone());
                        if writes > room {
                            let message = b"cannot write the file".to_vec();
                            let error = Error::Failed;
                            say(
                                frame.id,
                                Message::Failed {
                                    ns: 1,
                                    error,
                                    message,
                                },
                            );
                            continue;
                        }
                        say(frame.id, Message::Done { ns: 1, body });
                        if what == "run" {
                            say(frame.id, print("python 3.13.5\n"));
                        } else if what.ends_with("/all 0") {
                            // The output of the only `run` asked, the second
                            // request.
                            say(2, print("tree ab\n"));
                            let (state, signal) = (State::Exited(0), None);
                            say(
                                2,
                                Message::Ended {
                                    cell: 7,
                                    state,
                                    signal,
                                },
                            );
                        }
                    }
                });
            }
        });
        let mut client = Client::connect(&dir).unwrap();
        let cells = Unfinished::new(&dir);
        let deadline = Instant::now() + Duration::from_secs(60);
        let done =
            install(&mut client, &cells, (b"lock", &[wheel]), &[], deadline).and_then(|cell| {
                assert_eq!((cell.tree.as_str(), cell.python.as_str()), ("ab", "3.13.5"));
                import(&mut client, &cell, deadline)
            });
        drop(cells);
        let _ = std::fs::remove_dir_all(&dir.0);
        let asked = asked.lock().unwrap().clone();
        (done, asked)
    }

    /// Spec `cell-modules`, "Load that fails": wheels that do not fit start
    /// no cell; memory that is gone by the time they are written, or a cell
    /// that ends after it printed the digest, is a failed load, and its cell
    /// is ended.
    #[test]
    fn a_load_that_fails_leaves_no_cell() {
        let wheel = vec![1; PART + 1];
        let (done, asked) = against("load-large", PART as u64, 9, &wheel);
        assert!(done.unwrap_err().contains("its wheels take"));
        assert_eq!(asked, ["stats"]);
        let whole = format!("/build/wheels/0-0 {PART}");
        let (done, asked) = against("load-gone", u64::MAX, 1, &wheel);
        assert!(
            done.unwrap_err()
                .contains("cannot write its wheels into cell 7")
        );
        assert_eq!(
            asked,
            [
                "stats",
                "run",
                "limits",
                &whole,
                "/build/wheels/0-1 1",
                "kill 7"
            ]
        );
        let (done, asked) = against("load-ended", u64::MAX, 9, &wheel);
        assert_eq!(done.unwrap_err(), "cell 7 ended before `warm`: ");
        assert_eq!(
            asked[3..],
            [
                &whole,
                "/build/wheels/0-1 1",
                "/build/wheels/all 0",
                "/build/wheels/import 0",
                "kill 7"
            ]
        );
    }

    /// A builder that prints a line without end, or nothing at all, ends the
    /// wait.
    #[test]
    fn a_builder_is_not_waited_for_without_bound() {
        use std::io::{Read, Write};
        let wait = |line: Option<usize>, time: Duration| {
            let dir = state(&format!("until-{}", line.is_some()));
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
