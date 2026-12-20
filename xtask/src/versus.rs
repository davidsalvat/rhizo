//! `cargo xtask compare` (change `add-vm-comparison`, spec `comparisons`):
//! the comparison's agent (`cells/c/agent_state.c`) as a Rhizo cell and as
//! the `/init` of a Linux guest in Firecracker, through the same
//! operations, in one run on one host. Writes `compare-results.json` (the
//! shape of `bench`'s results) and a Markdown table of both sides.

use crate::bench::{Metric, Results, summarize};
use crate::vmm::{self, Accel, Bench, Guest, RunOptions, VmResult, Vmm};
use crate::{Profile, Result, build_kernel, report};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The agent's state sizes, in MiB (design D2).
const SIZES: [u16; 2] = [16, 128];
/// Copies of one saved agent (design D1).
const COPIES: [usize; 3] = [1, 10, 100];
/// Every VM's shape (design D9).
const CPUS: u32 = 1;
const MEMORY_MIB: u32 = 512;

/// `cargo xtask compare` options.
#[derive(Debug, Clone)]
pub struct Options {
    /// Boots of the Rhizo VM per state size.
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
    let kernel = build_kernel(Profile::Release, &["bench-cell"])?;
    let guest = Guest::Rhizo(kernel);
    for &mib in &opts.sizes {
        match rhizo(opts, &guest, mib) {
            Ok(samples) => push(&mut metrics, mib, "rhizo", opts.vmm.id(), samples),
            Err(why) => skipped.push((format!("{mib}mib/rhizo/{}", opts.vmm.id()), why)),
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
        });
    }
}

/// Rhizo's side: `opts.runs` boots of a `bench-cell` kernel with
/// `bench=compare mib=N` (design D6, D9).
fn rhizo(opts: &Options, guest: &Guest, mib: u16) -> Result<Samples> {
    let run = RunOptions {
        stop_at_ready: false,
        timeout: crate::bench::RUN_TIMEOUT,
        echo: false,
        accel: opts.accel,
        gdb: false,
        network: false,
        pci_card: false,
        cpus: CPUS,
        memory_mib: MEMORY_MIB,
        bench: Some(Bench::Compare { mib }),
        shard: None,
        selfcheck: None,
        control: false,
        vsock: None,
    };
    let mut samples = Samples::new();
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
        parse_rhizo(&out.output, &pss, &mut samples)?;
        if let Some(t) = out.time_to_ready {
            add(&mut samples, "boot_us", "us", t.as_secs_f64() * 1e6);
        }
    }
    Ok(samples)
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
/// each `compare-fork-N` mark (`pss`: mark name and bytes).
pub fn parse_rhizo(output: &str, pss: &[(String, u64)], samples: &mut Samples) -> Result {
    let number = |v: &str| -> Result<f64> {
        v.parse()
            .map_err(|_| format!("`{v}` is not a number in the compare lines"))
    };
    let mut forks = 0;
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
            "snapshot" => add(samples, "snapshot_bytes", "bytes", number(get("bytes")?)?),
            op @ ("cold" | "request" | "suspend" | "resume") => {
                for ns in get("ns")?.split(',') {
                    add(samples, &format!("{op}_us"), "us", number(ns)? / 1e3);
                }
            }
            other => return Err(format!("unknown compare operation `{other}`")),
        }
    }
    if forks != COPIES.len() || !samples.contains_key(&("resume_us".to_string(), "us")) {
        return Err("the Rhizo VM did not print every compare line".into());
    }
    Ok(())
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
        ("resume_us".into(), "Resume until the answer".into()),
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
    for &mib in sizes {
        out += &format!(
            "\n### {mib} MiB of state\n\n| Operation | Rhizo | Firecracker | Firecracker / Rhizo |\n\
             |---|---|---|---|\n"
        );
        for (name, label) in &rows {
            let (r, f) = (
                find(results, mib, name, "rhizo"),
                find(results, mib, name, "linux"),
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
            out += &format!("| {label} | {} | {} | {ratio} |\n", cell(r), cell(f));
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
        parse_rhizo(BOOT, &pss(), &mut samples).expect("parsed");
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
