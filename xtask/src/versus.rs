//! `cargo xtask compare` (change `add-vm-comparison`, spec `comparisons`):
//! the comparison's agent (`cells/c/agent_state.c`) as a Rhizo cell and as
//! the `/init` of a Linux guest in Firecracker, through the same
//! operations, in one run on one host. Writes `compare-results.json` (the
//! shape of `bench`'s results) and a Markdown table of both sides.

use crate::bench::{Metric, Results, summarize};
use crate::vmm::{self, Accel, Bench, Guest, RunOptions, VmResult, Vmm};
use crate::{Profile, Result, build_kernel, compare, refguest, report, tools};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

mod files;

/// The agent's state sizes, in MiB (design D2).
const SIZES: [u16; 2] = [16, 128];
/// Copies of one saved agent (design D1).
const COPIES: [usize; 3] = [1, 10, 100];
/// Firecracker boots (cold start, full snapshot) and restores per state
/// size, as many as the Rhizo kernel's samples per boot.
const SAMPLES: usize = 7;
/// Every VM's shape (design D9).
const CPUS: u32 = 1;
const MEMORY_MIB: u32 = 512;

/// `cargo xtask compare` options.
#[derive(Debug, Clone)]
pub struct Options {
    /// Boots of the Rhizo VM, and rounds of Firecracker copies, per state
    /// size.
    pub runs: usize,
    /// The VMM running the Rhizo VM (design D14).
    pub vmm: Vmm,
    pub accel: Accel,
    pub sizes: Vec<u16>,
    /// The results; the table goes next to it, as `.md`.
    pub output: PathBuf,
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut o = Self {
            runs: 3,
            vmm: Vmm::Firecracker,
            accel: Accel::Auto,
            sizes: SIZES.to_vec(),
            output: PathBuf::from("compare-results.json"),
        };
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            let mut value = |name: &str| {
                it.next()
                    .cloned()
                    .ok_or_else(|| format!("{name} needs a value"))
            };
            match arg.as_str() {
                "--runs" => {
                    o.runs = value("--runs")?
                        .parse()
                        .ok()
                        .filter(|&n| n > 0)
                        .ok_or("--runs needs a positive number")?;
                }
                "--vmm" => o.vmm = Vmm::parse(&value("--vmm")?)?,
                "--accel" => o.accel = Accel::parse(&value("--accel")?)?,
                "--mib" => {
                    o.sizes = value("--mib")?
                        .split(',')
                        .map(|s| s.parse().ok().filter(|&n| n > 0))
                        .collect::<Option<_>>()
                        .ok_or("--mib needs MiB counts, such as 16,128")?;
                }
                "--output" => o.output = PathBuf::from(value("--output")?),
                other => return Err(format!("unknown `compare` option `{other}`")),
            }
        }
        Ok(o)
    }
}

/// Samples of one side, by metric name (without the `compare.<MiB>mib.`
/// prefix) and unit.
type Samples = BTreeMap<(String, &'static str), Vec<f64>>;

/// Runs the comparison.
pub fn cmd(opts: &Options) -> Result {
    let (mut metrics, mut skipped) = (Vec::new(), Vec::new());
    // Rhizo through files on the host (design D17): a control kernel,
    // copied aside, since every build writes the same image.
    let built = build_kernel(Profile::Release, &["control"])?;
    let mut control = crate::target_dir().join("compare-control-kernel");
    if let Some(ext) = built.extension() {
        control.set_extension(ext);
    }
    std::fs::copy(&built, &control).map_err(|e| format!("cannot copy {}: {e}", built.display()))?;
    let kernel = build_kernel(Profile::Release, &["bench-cell"])?;
    let cells = crate::build_cells()?;
    let guest = Guest::Rhizo(kernel);
    let firecracker_missing = Vmm::Firecracker.unavailable_reason(opts.accel);
    let mut digests = BTreeMap::new();
    for &mib in &opts.sizes {
        let digest = match rhizo(opts, &guest, mib, Agent::C) {
            Ok((samples, digest)) => {
                push(&mut metrics, mib, "rhizo", opts.vmm.id(), samples);
                Some(digest)
            }
            Err(why) => {
                skipped.push((format!("{mib}mib/rhizo/{}", opts.vmm.id()), why));
                None
            }
        };
        if let Some(d) = &digest {
            digests.insert(mib, d.clone());
        }
        let what = format!("{mib}mib/linux/firecracker");
        if let Some(why) = &firecracker_missing {
            skipped.push((what, why.clone()));
        } else {
            let mut samples = Samples::new();
            match firecracker(
                opts,
                mib,
                &Agent::C.initramfs(&cells)?,
                Agent::C,
                digest.as_deref(),
                &mut samples,
                &mut skipped,
            ) {
                Ok(()) => push(&mut metrics, mib, "linux", "firecracker", samples),
                Err(why) => skipped.push((what, why)),
            }
        }
        // Last, so the rows above are measured as before (design D17).
        let dir = crate::target_dir().join(format!("compare-files-{mib}"));
        match files::measure(
            opts.vmm,
            opts.accel,
            &control,
            opts.runs,
            mib,
            digest.as_deref(),
            &dir,
        ) {
            Ok(samples) => push(&mut metrics, mib, "rhizo", opts.vmm.id(), samples),
            Err(why) => skipped.push((format!("{mib}mib/rhizo/{} files", opts.vmm.id()), why)),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    // The agent in CPython on both sides (design D18), after every row
    // above, so they are measured as before.
    let python = Agent::Python.initramfs(&cells);
    for &mib in &opts.sizes {
        let what = |side: &str| format!("{mib}mib/python/{side}");
        let initramfs = match &python {
            Ok(initramfs) => initramfs,
            Err(why) => {
                skipped.push((what("both"), why.clone()));
                continue;
            }
        };
        let digest = match rhizo(opts, &guest, mib, Agent::Python) {
            // The C agent's digest at the same size (design D18).
            Ok((_, digest)) if digests.get(&mib).is_some_and(|c| *c != digest) => {
                skipped.push((
                    what("both"),
                    format!(
                        "the agent in CPython answered digest {digest}, the C agent {}",
                        digests[&mib]
                    ),
                ));
                continue;
            }
            Ok((samples, digest)) => {
                push(&mut metrics, mib, "rhizo", opts.vmm.id(), prefixed(samples));
                Some(digest)
            }
            Err(why) => {
                skipped.push((what(opts.vmm.id()), why));
                None
            }
        };
        if let Some(why) = &firecracker_missing {
            skipped.push((what("firecracker"), why.clone()));
            continue;
        }
        let mut samples = Samples::new();
        match firecracker(
            opts,
            mib,
            initramfs,
            Agent::Python,
            digest.as_deref(),
            &mut samples,
            &mut skipped,
        ) {
            Ok(()) => push(&mut metrics, mib, "linux", "firecracker", prefixed(samples)),
            Err(why) => skipped.push((what("firecracker"), why)),
        }
    }
    let results = crate::bench::results("compare", metrics, skipped);
    let text = serde_json::to_string_pretty(&results.to_json()).expect("serializable");
    std::fs::write(&opts.output, text + "\n")
        .map_err(|e| format!("cannot write {}: {e}", opts.output.display()))?;
    let table = table(&results, &opts.sizes);
    let path = opts.output.with_extension("md");
    std::fs::write(&path, &table).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    report::text(&table);
    report::text(&format!(
        "results written to {} and {}",
        opts.output.display(),
        path.display()
    ));
    Ok(())
}

/// The agent compared: `cells/c/agent_state.c`, or the same protocol and
/// digests in CPython (`cells/python/agent_state.py`, design D18).
#[derive(Clone, Copy, PartialEq)]
enum Agent {
    C,
    Python,
}

impl Agent {
    /// The Linux guest's initramfs: the C agent as `/init`; or beside it
    /// the CPython cell's tree (the static CPython, its standard library,
    /// the scripts in `/app`).
    fn initramfs(self, cells: &Path) -> Result<Vec<u8>> {
        let read =
            |p: &Path| std::fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()));
        let agent = read(&cells.join("agent_state"))?;
        if self == Agent::C {
            return Ok(refguest::initramfs_with(&agent, &[]));
        }
        let root = crate::cpython::root();
        if !root.join("usr/bin/python3").exists() {
            return Err("CPython not built (RHIZO_CPYTHON_SRC unset)".into());
        }
        let mut files = Vec::new();
        compare::collect(&root, "", &mut files)?;
        let entries: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(n, d)| (n.as_str(), d.as_slice()))
            .collect();
        Ok(refguest::initramfs_with(&agent, &entries))
    }

    /// What the Linux kernel's command line adds for `mib` MiB: the
    /// arguments of `/init`, or CPython as the first program instead.
    fn boot_args(self, mib: u16) -> String {
        match self {
            Agent::C => format!("-- {mib}"),
            Agent::Python => format!("rdinit=/usr/bin/python3 -- /app/agent_state.py {mib}"),
        }
    }
}

/// `samples` under the CPython agent's names (`python.<name>`).
fn prefixed(samples: Samples) -> Samples {
    samples
        .into_iter()
        .map(|((name, unit), v)| ((format!("python.{name}"), unit), v))
        .collect()
}

/// Adds one metric per sampled figure of one side.
fn push(metrics: &mut Vec<Metric>, mib: u16, guest: &str, vmm: &str, samples: Samples) {
    for ((name, unit), mut values) in samples {
        let (median, p90) = summarize(&mut values);
        metrics.push(Metric {
            name: format!("compare.{mib}mib.{name}"),
            guest: guest.into(),
            vmm: Some(vmm.into()),
            unit: unit.into(),
            median,
            p90,
            runs: values.len(),
            boots: Vec::new(),
        });
    }
}

/// Rhizo's side: `opts.runs` boots of a `bench-cell` kernel with
/// `bench=compare mib=N` (design D6, D9); its samples, and the digest the
/// agent answered.
fn rhizo(opts: &Options, guest: &Guest, mib: u16, agent: Agent) -> Result<(Samples, String)> {
    let run = RunOptions {
        stop_at_ready: false,
        timeout: crate::bench::RUN_TIMEOUT,
        limit: None,
        echo: false,
        accel: opts.accel,
        gdb: false,
        network: false,
        pci_card: false,
        cpus: CPUS,
        pin: false,
        clear_buffers: false,
        memory_mib: MEMORY_MIB,
        bench: Some(Bench::Compare {
            mib,
            python: agent == Agent::Python,
        }),
        shard: None,
        selfcheck: None,
        control: false,
        broker: None,
        store: None,
        vsock: None,
        leave_free: true,
    };
    let (mut samples, mut digest) = (Samples::new(), String::new());
    for boot in 0..opts.runs {
        report::text(&format!(
            "compare: rhizo, {mib} MiB, boot {} of {} on {}",
            boot + 1,
            opts.runs,
            opts.vmm.id()
        ));
        let out = vmm::run(opts.vmm, guest, run)?;
        if matches!(out.result, VmResult::Failed | VmResult::TimedOut) {
            let tail: Vec<&str> = out.output.lines().rev().take(20).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            return Err(format!(
                "the Rhizo VM ended {:?}; its console ended with:\n{}",
                out.result,
                tail.join("\n")
            ));
        }
        let pss: Vec<(String, u64)> = out
            .marks
            .iter()
            .filter_map(|m| Some((m.name.clone(), m.pss_bytes?)))
            .collect();
        digest = parse_rhizo(&out.output, &pss, &mut samples)?;
        if let Some(t) = out.time_to_ready {
            add(&mut samples, "boot_us", "us", t.as_secs_f64() * 1e6);
        }
    }
    Ok((samples, digest))
}

fn add(samples: &mut Samples, name: &str, unit: &'static str, value: f64) {
    samples
        .entry((name.to_string(), unit))
        .or_default()
        .push(value);
}

/// The `key=value` fields of a `rhizo-compare` line.
fn fields(line: &str) -> BTreeMap<&str, &str> {
    line.split_whitespace()
        .filter_map(|kv| kv.split_once('='))
        .collect()
}

/// Reads one Rhizo boot: its `rhizo-compare` lines, and the VM's PSS at
/// each `compare-fork-N` mark (`pss`: mark name and bytes); returns the
/// digest the agent answered.
pub fn parse_rhizo(output: &str, pss: &[(String, u64)], samples: &mut Samples) -> Result<String> {
    let number = |v: &str| -> Result<f64> {
        v.parse()
            .map_err(|_| format!("`{v}` is not a number in the compare lines"))
    };
    let (mut forks, mut digest) = (0, None);
    for line in output.lines() {
        let Some(at) = line.find("rhizo-compare ") else {
            continue;
        };
        let f = fields(&line[at..]);
        let get = |k: &str| {
            f.get(k)
                .copied()
                .ok_or(format!("no `{k}` in `{}`", &line[at..]))
        };
        match get("op")? {
            "fork" => {
                let n: usize = get("n")?.parse().map_err(|_| "bad copy count")?;
                add(
                    samples,
                    &format!("fork_{n}_us"),
                    "us",
                    number(get("ns")?)? / 1e3,
                );
                let cell = number(get("cell_bytes")?)?;
                add(samples, &format!("cell_bytes_{n}"), "bytes", cell);
                let mark = format!("compare-fork-{n}");
                if let Some((_, bytes)) = pss.iter().find(|(m, _)| *m == mark) {
                    add(
                        samples,
                        &format!("host_bytes_{n}"),
                        "bytes",
                        *bytes as f64 / n as f64,
                    );
                }
                forks += 1;
            }
            "snapshot" => {
                add(samples, "snapshot_bytes", "bytes", number(get("bytes")?)?);
                digest = Some(get("digest")?.to_string());
            }
            "diff" => add(samples, "diff_bytes", "bytes", number(get("bytes")?)?),
            "save_diff_file" => add(samples, "save_diff_bytes", "bytes", number(get("bytes")?)?),
            op @ ("cold" | "request" | "suspend" | "suspend_diff" | "save_diff" | "resume") => {
                for ns in get("ns")?.split(',') {
                    add(samples, &format!("{op}_us"), "us", number(ns)? / 1e3);
                }
            }
            other => return Err(format!("unknown compare operation `{other}`")),
        }
    }
    match digest {
        Some(digest) if forks == COPIES.len() => Ok(digest),
        _ => Err("the Rhizo VM did not print every compare line".into()),
    }
}

/// Firecracker's side for one state size (design D1, D3, D4, D8, D10 to
/// D13): the agent as the `/init` of a Linux guest. `digest`: Rhizo's
/// answer for the same state, which every answer here must equal.
fn firecracker(
    opts: &Options,
    mib: u16,
    initramfs: &[u8],
    agent: Agent,
    digest: Option<&str>,
    samples: &mut Samples,
    skipped: &mut Vec<(String, String)>,
) -> Result {
    let binary = tools::firecracker()?;
    let kernel = tools::reference_kernel()?;
    // Sockets and snapshots under /tmp: a socket's path has at most 107 bytes.
    let dir = std::env::temp_dir().join(format!("rhizo-versus-{}-{mib}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let initrd = dir.join("initrd.cpio");
    std::fs::write(&initrd, initramfs).map_err(|e| e.to_string())?;
    let config = |dirty: bool| {
        format!(
            "{{\"boot-source\": {{\"kernel_image_path\": {:?}, \"boot_args\": {:?}, \
             \"initrd_path\": {:?}}}, \"drives\": [], \"machine-config\": {{\"vcpu_count\": \
             {CPUS}, \"mem_size_mib\": {MEMORY_MIB}, \"track_dirty_pages\": {dirty}}}}}",
            kernel.display().to_string(),
            format!(
                "{} {}",
                vmm::linux_cmdline(Vmm::Firecracker),
                agent.boot_args(mib)
            ),
            initrd.display().to_string()
        )
    };
    let result = (|| {
        let mut expected = digest.map(str::to_string);
        let mut check = |answer: String| -> Result {
            match &expected {
                Some(d) if *d != answer => Err(format!(
                    "the Linux guest answered digest {answer}, Rhizo {d}: not the same state"
                )),
                Some(_) => Ok(()),
                None => {
                    expected = Some(answer);
                    Ok(())
                }
            }
        };
        let base = dir.join("base");
        // Cold starts, requests and full snapshots, on boots without
        // dirty-page tracking (design D13).
        for boot in 0..SAMPLES {
            report::text(&format!(
                "compare: firecracker, {mib} MiB, boot {} of {SAMPLES}",
                boot + 1
            ));
            let t0 = Instant::now();
            let mut vm = Fc::boot(&binary, &dir, &config(false), boot)?;
            vm.wait("agent-ready ")?;
            check(vm.request()?)?;
            add(samples, "cold_us", "us", micros(t0));
            for _ in 0..3 {
                let t0 = Instant::now();
                check(vm.request()?)?;
                add(samples, "request_us", "us", micros(t0));
            }
            let snap = dir.join(format!("snap-{boot}"));
            let t0 = Instant::now();
            vm.pause()?;
            vm.snapshot(&snap, "Full")?;
            let (took, bytes) = (micros(t0), snapshot_bytes(&snap)? as f64);
            // Its snapshot is a file already: the same figures face
            // Rhizo's file (design D17).
            for (name, unit, value) in [
                ("suspend_us", "us", took),
                ("file_suspend_us", "us", took),
                ("snapshot_bytes", "bytes", bytes),
                ("file_snapshot_bytes", "bytes", bytes),
            ] {
                add(samples, name, unit, value);
            }
            drop(vm);
            if boot == 0 {
                rename_snapshot(&snap, &base)?;
            } else {
                remove_snapshot(&snap);
            }
        }
        // Diff snapshots on boots of their own, with dirty-page tracking.
        for boot in 0..opts.runs {
            let mut vm = Fc::boot(&binary, &dir, &config(true), 100 + boot)?;
            vm.wait("agent-ready ")?;
            check(vm.request()?)?;
            let full = dir.join("diff-base");
            vm.pause()?;
            vm.snapshot(&full, "Full")?;
            vm.resume()?;
            check(vm.request()?)?;
            let diff = dir.join("diff");
            let t0 = Instant::now();
            vm.pause()?;
            let taken = vm.snapshot(&diff, "Diff");
            let elapsed = micros(t0);
            drop(vm);
            remove_snapshot(&full);
            match taken {
                Ok(()) => {
                    // Its diff snapshot is a file already: the same
                    // figures face Rhizo's diff save (task 4.2 of
                    // `diff-save`).
                    let bytes = snapshot_bytes(&diff)? as f64;
                    for (name, unit, value) in [
                        ("suspend_diff_us", "us", elapsed),
                        ("save_diff_us", "us", elapsed),
                        ("file_diff_us", "us", elapsed),
                        ("diff_bytes", "bytes", bytes),
                        ("save_diff_bytes", "bytes", bytes),
                        ("file_diff_bytes", "bytes", bytes),
                    ] {
                        add(samples, name, unit, value);
                    }
                    remove_snapshot(&diff);
                }
                Err(why) => {
                    skipped.push((format!("{mib}mib/linux/firecracker diff snapshot"), why));
                    break;
                }
            }
        }
        // Restores until the answer; the first one, which fills the page
        // cache, is dropped (design D12).
        for i in 0..=SAMPLES {
            let t0 = Instant::now();
            let mut vm = Fc::restore(&binary, &dir, &base, 200 + i)?;
            check(vm.request()?)?;
            if i > 0 {
                let took = micros(t0);
                add(samples, "resume_us", "us", took);
                // Restored from its file: the same figure faces Rhizo's
                // load from a file (design D17).
                add(samples, "file_resume_us", "us", took);
            }
        }
        // Copies: N restores of one snapshot, one after the other, all
        // kept until their PSS is read (design D10, D11).
        for (round, n) in (0..opts.runs).flat_map(|r| COPIES.map(|n| (r, n))) {
            report::text(&format!(
                "compare: firecracker, {mib} MiB, {n} copies, round {} of {}",
                round + 1,
                opts.runs
            ));
            let t0 = Instant::now();
            let mut copies = Vec::with_capacity(n);
            for i in 0..n {
                let mut vm = Fc::restore(&binary, &dir, &base, 1000 + i)?;
                check(vm.request()?)?;
                copies.push(vm);
            }
            add(samples, &format!("fork_{n}_us"), "us", micros(t0));
            let mut pss = 0;
            for (i, vm) in copies.iter_mut().enumerate() {
                let pid = vm.child.id();
                pss += vmm::process_pss_bytes(pid).ok_or_else(|| {
                    let state = match vm.child.try_wait() {
                        Ok(Some(status)) => format!("it ended: {status}"),
                        Ok(None) => std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
                            .err()
                            .map_or("its smaps_rollup has no Pss line".into(), |e| e.to_string()),
                        Err(e) => e.to_string(),
                    };
                    format!(
                        "cannot read the PSS of Firecracker copy {i} of {n} (pid {pid}): {state}"
                    )
                })?;
            }
            add(
                samples,
                &format!("host_bytes_{n}"),
                "bytes",
                pss as f64 / n as f64,
            );
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn micros(t0: Instant) -> f64 {
    t0.elapsed().as_secs_f64() * 1e6
}

/// A Firecracker snapshot's host footprint: the state file and the memory
/// file's allocated blocks (it may be sparse).
fn snapshot_bytes(snap: &Path) -> Result<u64> {
    use std::os::unix::fs::MetadataExt;
    let meta = |ext: &str| {
        std::fs::metadata(snap.with_extension(ext))
            .map_err(|e| format!("no snapshot {ext} file: {e}"))
    };
    Ok(meta("state")?.len() + meta("mem")?.blocks() * 512)
}

fn rename_snapshot(from: &Path, to: &Path) -> Result {
    for ext in ["state", "mem"] {
        std::fs::rename(from.with_extension(ext), to.with_extension(ext))
            .map_err(|e| format!("cannot keep the snapshot: {e}"))?;
    }
    Ok(())
}

fn remove_snapshot(snap: &Path) {
    for ext in ["state", "mem"] {
        let _ = std::fs::remove_file(snap.with_extension(ext));
    }
}

/// One Firecracker process: its API socket, its serial console's input,
/// and the lines of its output. Killed when dropped.
struct Fc {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    socket: PathBuf,
}

impl Fc {
    /// How long a guest has to print a line.
    const TIMEOUT: Duration = Duration::from_secs(60);

    fn spawn(binary: &Path, dir: &Path, id: usize, config: Option<&Path>) -> Result<Self> {
        let socket = dir.join(format!("fc-{id}.sock"));
        let _ = std::fs::remove_file(&socket);
        let mut cmd = Command::new(binary);
        cmd.arg("--api-sock").arg(&socket);
        if let Some(config) = config {
            cmd.arg("--config-file").arg(config);
        }
        let mut child = cmd
            .args(["--level", "Error"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start Firecracker: {e}"))?;
        let stdin = child.stdin.take().ok_or("no Firecracker input")?;
        let stdout = child.stdout.take().ok_or("no Firecracker output")?;
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            lines,
            socket,
        })
    }

    /// Boots a guest from `config`.
    fn boot(binary: &Path, dir: &Path, config: &str, id: usize) -> Result<Self> {
        let path = dir.join(format!("config-{id}.json"));
        std::fs::write(&path, config).map_err(|e| e.to_string())?;
        Self::spawn(binary, dir, id, Some(&path))
    }

    /// A new process restoring snapshot `snap` and resuming it, its memory
    /// file mapped privately (`File` backend).
    fn restore(binary: &Path, dir: &Path, snap: &Path, id: usize) -> Result<Self> {
        let vm = Self::spawn(binary, dir, id, None)?;
        compare::wait_for_socket(&vm.socket, Instant::now() + Duration::from_secs(10))?;
        let load = format!(
            "{{\"snapshot_path\": {:?}, \"mem_backend\": {{\"backend_type\": \"File\", \
             \"backend_path\": {:?}}}, \"resume_vm\": true}}",
            snap.with_extension("state").display().to_string(),
            snap.with_extension("mem").display().to_string()
        );
        compare::api(&vm.socket, "PUT", "/snapshot/load", &load)?;
        Ok(vm)
    }

    /// The first output line containing `text`.
    fn wait(&mut self, text: &str) -> Result<String> {
        let deadline = Instant::now() + Self::TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.contains(text) => return Ok(line),
                Ok(_) => {}
                Err(_) => return Err(format!("the Linux guest printed no `{text}` in 60 s")),
            }
        }
    }

    /// Sends the agent one request; returns the digest it answered.
    fn request(&mut self) -> Result<String> {
        self.stdin
            .write_all(b"go\n")
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("cannot write to the serial console: {e}"))?;
        let line = self.wait("agent-answer ")?;
        Ok(line
            .trim_end()
            .rsplit(' ')
            .next()
            .unwrap_or_default()
            .to_string())
    }

    fn pause(&self) -> Result {
        compare::api(&self.socket, "PATCH", "/vm", "{\"state\": \"Paused\"}").map(drop)
    }

    fn resume(&self) -> Result {
        compare::api(&self.socket, "PATCH", "/vm", "{\"state\": \"Resumed\"}").map(drop)
    }

    /// A snapshot of `kind` (`Full` or `Diff`) into `snap`'s `.state` and
    /// `.mem` files.
    fn snapshot(&self, snap: &Path, kind: &str) -> Result {
        let body = format!(
            "{{\"snapshot_type\": {kind:?}, \"snapshot_path\": {:?}, \"mem_file_path\": {:?}}}",
            snap.with_extension("state").display().to_string(),
            snap.with_extension("mem").display().to_string()
        );
        compare::api(&self.socket, "PUT", "/snapshot/create", &body).map(drop)
    }
}

impl Drop for Fc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// The metric `compare.<mib>mib.<name>` of `guest`, if measured.
fn find<'a>(results: &'a Results, mib: u16, name: &str, guest: &str) -> Option<&'a Metric> {
    let full = format!("compare.{mib}mib.{name}");
    results
        .metrics
        .iter()
        .find(|m| m.name == full && m.guest == guest)
}

/// A figure for the table: microseconds as µs or ms, bytes as KiB, MiB
/// or GiB.
fn human(value: f64, unit: &str) -> String {
    match unit {
        "us" if value >= 1000.0 => format!("{:.1} ms", value / 1000.0),
        "us" => format!("{value:.0} µs"),
        "bytes" if value >= (1u64 << 30) as f64 => {
            format!("{:.2} GiB", value / (1u64 << 30) as f64)
        }
        "bytes" if value >= (1u64 << 20) as f64 => {
            format!("{:.1} MiB", value / (1u64 << 20) as f64)
        }
        "bytes" => format!("{:.0} KiB", value / 1024.0),
        _ => format!("{value}"),
    }
}

/// The Markdown table: per state size, each operation with Rhizo,
/// Firecracker and Firecracker's figure divided by Rhizo's; "—" where a
/// side has no figure (design D14).
pub fn table(results: &Results, sizes: &[u16]) -> String {
    let mut rows: Vec<(String, String)> = vec![
        ("cold_us".into(), "Cold start until the answer".into()),
        ("request_us".into(), "One request to a running agent".into()),
        ("suspend_us".into(), "Suspend (full snapshot)".into()),
        (
            "suspend_diff_us".into(),
            "Diff snapshot after one request".into(),
        ),
        ("snapshot_bytes".into(), "Snapshot size".into()),
        ("diff_bytes".into(), "Diff snapshot size".into()),
        (
            "save_diff_us".into(),
            "Diff saved as a file after one request".into(),
        ),
        ("save_diff_bytes".into(), "Diff file size".into()),
        ("resume_us".into(), "Resume until the answer".into()),
        (
            "file_suspend_us".into(),
            "Suspend to a file on the host".into(),
        ),
        ("file_snapshot_bytes".into(), "Snapshot file size".into()),
        (
            "file_diff_us".into(),
            "Diff to a file on the host after one request".into(),
        ),
        (
            "file_diff_bytes".into(),
            "Diff file size on the host".into(),
        ),
        (
            "file_resume_us".into(),
            "From a file on the host until the answer".into(),
        ),
    ];
    for n in COPIES {
        rows.push((
            format!("fork_{n}_us"),
            format!("Fork {n} until all answered"),
        ));
    }
    for n in COPIES {
        rows.push((
            format!("host_bytes_{n}"),
            format!("Host memory per instance at {n}"),
        ));
    }
    for n in COPIES {
        rows.push((
            format!("cell_bytes_{n}"),
            format!("Kernel memory per cell at {n}"),
        ));
    }
    rows.push(("boot_us".into(), "Rhizo VM boot (once per machine)".into()));
    let mut out = String::new();
    let sections = sizes
        .iter()
        .map(|&mib| (mib, "", format!("{mib} MiB of state")))
        .chain(
            sizes
                .iter()
                .map(|&mib| (mib, "python.", format!("CPython agent, {mib} MiB of state"))),
        );
    for (mib, prefix, title) in sections {
        let mut body = String::new();
        for (name, label) in &rows {
            let name = format!("{prefix}{name}");
            let (r, f) = (
                find(results, mib, &name, "rhizo"),
                find(results, mib, &name, "linux"),
            );
            if r.is_none() && f.is_none() {
                continue;
            }
            let cell = |m: Option<&Metric>| {
                m.map_or("—".to_string(), |m| {
                    format!(
                        "{} (p90 {}, {} runs)",
                        human(m.median, &m.unit),
                        human(m.p90, &m.unit),
                        m.runs
                    )
                })
            };
            let ratio = match (r, f) {
                (Some(r), Some(f)) if r.median > 0.0 => format!("{:.1}×", f.median / r.median),
                _ => "—".into(),
            };
            body += &format!("| {label} | {} | {} | {ratio} |\n", cell(r), cell(f));
        }
        if !body.is_empty() {
            out += &format!(
                "\n### {title}\n\n| Operation | Rhizo | Firecracker | Firecracker / Rhizo |\n\
                 |---|---|---|---|\n{body}"
            );
        }
    }
    if let Some(runner) = &results.runner {
        out += &format!(
            "\nRunner class `{}`, {} CPUs, KVM: {}; {}.\n",
            runner.class(),
            runner.cores,
            runner.kvm,
            results.date
        );
    }
    for (what, why) in &results.skipped {
        out += &format!("\nSkipped `{what}`: {why}\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOT: &str = "\
        rhizo-mark compare-template\n\
        rhizo-mark compare-fork-1\n\
        rhizo-compare op=fork n=1 ns=50000 cell_bytes=40960\n\
        rhizo-mark compare-fork-10\n\
        rhizo-compare op=fork n=10 ns=500000 cell_bytes=36864\n\
        rhizo-mark compare-fork-100\n\
        rhizo-compare op=fork n=100 ns=5000000 cell_bytes=32768\n\
        rhizo-compare op=cold ns=9000000,11000000\n\
        rhizo-compare op=request ns=4000,6000\n\
        rhizo-compare op=suspend ns=2000000\n\
        rhizo-compare op=resume ns=3000000\n\
        rhizo-compare op=snapshot bytes=16846848 digest=abcd\n";

    /// The diff lines a boot prints after `BOOT`'s (change
    /// `incremental-suspend`).
    const DIFF: &str = "\
        rhizo-compare op=suspend_diff ns=40000,60000\n\
        rhizo-compare op=diff bytes=12288\n\
        rhizo-compare op=save_diff ns=70000,90000\n\
        rhizo-compare op=save_diff_file bytes=20480\n";

    fn pss() -> Vec<(String, u64)> {
        vec![
            ("compare-fork-1".into(), 64 << 20),
            ("compare-fork-10".into(), 70 << 20),
            ("compare-fork-100".into(), 100 << 20),
        ]
    }

    #[test]
    fn versus_rhizo_lines_become_samples() {
        let mut samples = Samples::new();
        assert_eq!(
            parse_rhizo(&format!("{BOOT}{DIFF}"), &pss(), &mut samples).as_deref(),
            Ok("abcd")
        );
        let get = |k: &str, u| samples[&(k.to_string(), u)].clone();
        assert_eq!(get("cold_us", "us"), vec![9000.0, 11000.0]);
        assert_eq!(get("request_us", "us"), vec![4.0, 6.0]);
        assert_eq!(get("fork_100_us", "us"), vec![5000.0]);
        assert_eq!(get("cell_bytes_10", "bytes"), vec![36864.0]);
        assert_eq!(
            get("host_bytes_100", "bytes"),
            vec![(100u64 << 20) as f64 / 100.0]
        );
        assert_eq!(get("snapshot_bytes", "bytes"), vec![16846848.0]);
        assert_eq!(get("suspend_diff_us", "us"), vec![40.0, 60.0]);
        assert_eq!(get("diff_bytes", "bytes"), vec![12288.0]);
        assert_eq!(get("save_diff_us", "us"), vec![70.0, 90.0]);
        assert_eq!(get("save_diff_bytes", "bytes"), vec![20480.0]);
    }

    #[test]
    fn versus_an_unfinished_boot_is_an_error() {
        let cut = &BOOT[..BOOT.find("rhizo-compare op=cold").unwrap()];
        assert!(parse_rhizo(cut, &pss(), &mut Samples::new()).is_err());
    }

    #[test]
    fn versus_table_shows_both_sides_and_missing_figures() {
        let mut samples = Samples::new();
        parse_rhizo(BOOT, &pss(), &mut samples).expect("parsed");
        let mut metrics = Vec::new();
        push(&mut metrics, 16, "rhizo", "firecracker", samples);
        let mut linux = Samples::new();
        add(&mut linux, "cold_us", "us", 200_000.0);
        push(&mut metrics, 16, "linux", "firecracker", linux);
        let results = Results {
            environment: "compare".into(),
            date: "2026-12-20".into(),
            kvm: true,
            metrics,
            skipped: vec![("16mib/linux/firecracker diff".into(), "refused".into())],
            runner: None,
        };
        let table = table(&results, &[16]);
        assert!(
            table.contains("| Cold start until the answer | 10.0 ms (p90 11.0 ms, 2 runs) | 200.0 ms (p90 200.0 ms, 1 runs) | 20.0× |"),
            "{table}"
        );
        assert!(
            table.contains("| Resume until the answer | 3.0 ms (p90 3.0 ms, 1 runs) | — | — |"),
            "{table}"
        );
        assert!(
            !table.contains("Diff snapshot size"),
            "rows nobody measured are left out"
        );
        assert!(table.contains("Skipped `16mib/linux/firecracker diff`: refused"));
    }

    #[test]
    fn versus_table_shows_rhizo_diff_rows() {
        let mut samples = Samples::new();
        parse_rhizo(&format!("{BOOT}{DIFF}"), &pss(), &mut samples).expect("parsed");
        let mut metrics = Vec::new();
        push(&mut metrics, 16, "rhizo", "firecracker", samples);
        let mut linux = Samples::new();
        add(&mut linux, "save_diff_us", "us", 4000.0);
        add(&mut linux, "save_diff_bytes", "bytes", 1048576.0);
        push(&mut metrics, 16, "linux", "firecracker", linux);
        let results = Results {
            environment: "compare".into(),
            date: "2026-12-21".into(),
            kvm: true,
            metrics,
            skipped: Vec::new(),
            runner: None,
        };
        let table = table(&results, &[16]);
        assert!(
            table.contains("| Diff snapshot size | 12 KiB (p90 12 KiB, 1 runs) | — | — |"),
            "{table}"
        );
        assert!(
            table.contains(
                "| Diff snapshot after one request | 50 µs (p90 60 µs, 2 runs) | — | — |"
            ),
            "{table}"
        );
        assert!(
            table.contains(
                "| Diff saved as a file after one request | 80 µs (p90 90 µs, 2 runs) | 4.0 ms (p90 4.0 ms, 1 runs) | 50.0× |"
            ),
            "{table}"
        );
        assert!(
            table.contains("| Diff file size | 20 KiB (p90 20 KiB, 1 runs) | 1.0 MiB (p90 1.0 MiB, 1 runs) | 51.2× |"),
            "{table}"
        );
    }

    /// Both sides through files on the host (design D17) share rows.
    #[test]
    fn versus_table_shows_rows_through_files() {
        let (mut rhizo, mut linux) = (Samples::new(), Samples::new());
        for (samples, us, bytes) in [(&mut rhizo, 20000.0, 2.0e6), (&mut linux, 2.0e6, 5.0e8)] {
            add(samples, "file_suspend_us", "us", us);
            add(samples, "file_snapshot_bytes", "bytes", bytes);
            add(samples, "file_resume_us", "us", us / 4.0);
        }
        let mut metrics = Vec::new();
        push(&mut metrics, 16, "rhizo", "firecracker", rhizo);
        push(&mut metrics, 16, "linux", "firecracker", linux);
        let results = Results {
            environment: "compare".into(),
            date: "2026-12-26".into(),
            kvm: true,
            metrics,
            skipped: Vec::new(),
            runner: None,
        };
        let table = table(&results, &[16]);
        for row in [
            "| Suspend to a file on the host | 20.0 ms (p90 20.0 ms, 1 runs) | 2000.0 ms (p90 2000.0 ms, 1 runs) | 100.0× |",
            "| Snapshot file size | 1.9 MiB (p90 1.9 MiB, 1 runs) | 476.8 MiB (p90 476.8 MiB, 1 runs) | 250.0× |",
            "| From a file on the host until the answer | 5.0 ms (p90 5.0 ms, 1 runs) | 500.0 ms (p90 500.0 ms, 1 runs) | 100.0× |",
        ] {
            assert!(table.contains(row), "{row}\n{table}");
        }
        assert!(!table.contains("Diff to a file"), "{table}");
    }

    #[test]
    fn versus_options() {
        let args: Vec<String> = ["--runs", "2", "--vmm", "microvm", "--mib", "8,32"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let o = Options::parse(&args).expect("parsed");
        assert_eq!((o.runs, o.vmm, o.sizes), (2, Vmm::QemuMicrovm, vec![8, 32]));
        assert!(Options::parse(&["--mib".into(), "0".into()]).is_err());
    }
}
