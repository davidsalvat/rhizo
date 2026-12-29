//! The reference workloads of `cargo xtask bench` (change
//! `add-reference-workloads`): a `bench-cell` kernel booted with
//! `bench=laptop` or `bench=server` per run, its result line turned into
//! metrics, and the host's view added (the VMM's CPU time while the guest
//! idles).

use crate::bench::{Metric, Only, Options, RUN_TIMEOUT, deterministic, summarize};
use crate::vmm::{self, Bench, Guest, Mark, RunOptions, VmResult, VmRun, Vmm};
use crate::{Profile, Result, build_kernel, report};
use std::collections::BTreeMap;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::Duration;

/// Memory of the laptop VM: the agents, their snapshots and the template.
const LAPTOP_MEMORY_MIB: u32 = 512;
/// Virtual CPUs of the laptop VM: a laptop gives its agents more than one,
/// and every CPU idles while the agents wait.
const LAPTOP_CPUS: u32 = 2;
/// Memory of the server VM: 10,000 active cells and the out-of-memory push.
const SERVER_MEMORY_MIB: u32 = 1024;

/// Memory of the dataset VM: volumes may take a quarter of it, and one here
/// has a cache of 96 MiB.
const DATASET_MEMORY_MIB: u32 = 512;

/// Measures the workloads `opts` asks for on every VMM available.
pub fn measure(
    opts: &Options,
    metrics: &mut Vec<Metric>,
    skipped: &mut Vec<(String, String)>,
) -> Result {
    if opts.workload.is_none_or(|w| w == Only::Dataset) {
        dataset(opts, metrics, skipped)?;
    }
    if opts.workload == Some(Only::Dataset) {
        return Ok(());
    }
    let kernel = build_kernel(Profile::Release, &["bench-cell"])?;
    let guest = Guest::Rhizo(kernel);
    for &vmm in &opts.vmms {
        if let Some(why) = vmm.unavailable_reason(opts.accel) {
            if opts.workload.is_some() {
                skipped.push((vmm.id().into(), why));
            }
            continue; // otherwise already reported by the boot benchmark
        }
        if opts.workload != Some(Only::Server) {
            laptop(opts, vmm, &guest, metrics, skipped)?;
        }
        if opts.workload != Some(Only::Laptop) {
            server(opts, vmm, &guest, metrics)?;
        }
    }
    Ok(())
}

/// Adds one metric of `vmm` from its samples (none: nothing).
fn push(metrics: &mut Vec<Metric>, vmm: Vmm, name: &str, unit: &str, values: &mut [f64]) {
    if values.is_empty() {
        return;
    }
    let (median, p90) = summarize(values);
    metrics.push(Metric {
        name: name.into(),
        guest: "rhizo".into(),
        vmm: Some(vmm.id().into()),
        unit: unit.into(),
        median,
        p90,
        runs: values.len(),
        boots: Vec::new(),
    });
}

/// The `key=value` numbers of the line of `output` starting with `prefix`.
fn fields(output: &str, prefix: &str) -> Option<BTreeMap<String, u64>> {
    let line = output.lines().find(|l| l.starts_with(prefix))?;
    Some(
        line.split_whitespace()
            .filter_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                Some((k.to_string(), v.parse().ok()?))
            })
            .collect(),
    )
}

/// The VMM's share of one host CPU between the marks `from` and `to`, in
/// percent (design D6).
fn host_cpu_pct(marks: &[Mark], from: &str, to: &str) -> Option<f64> {
    let find = |name: &str| marks.iter().find(|m| m.name == name);
    let (a, b) = (find(from)?, find(to)?);
    let wall = b.at.checked_sub(a.at)?.as_nanos() as f64;
    let cpu = b.cpu_ns?.checked_sub(a.cpu_ns?)? as f64;
    (wall > 0.0).then(|| 100.0 * cpu / wall)
}

/// A run that went wrong: what to tell the developer.
fn failed(what: &str, vmm: Vmm, out: &VmRun) -> String {
    let tail: String = out
        .output
        .lines()
        .rev()
        .take(30)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "the {what} workload failed on {} ({:?}); last output:\n{tail}",
        vmm.id(),
        out.result
    )
}

/// The figures of one laptop run (design D1).
#[derive(Debug, PartialEq)]
struct Laptop {
    values: Vec<(&'static str, &'static str, f64)>,
}

/// Reads a laptop run; the reason when the guest skipped it.
fn parse_laptop(out: &VmRun) -> std::result::Result<Laptop, String> {
    if let Some(line) = out
        .output
        .lines()
        .find(|l| l.starts_with("rhizo-laptop skipped: "))
    {
        return Err(line["rhizo-laptop skipped: ".len()..].trim().to_string());
    }
    let f = fields(&out.output, "rhizo-laptop ").ok_or("no `rhizo-laptop` line")?;
    let get = |k: &str| {
        f.get(k)
            .copied()
            .ok_or(format!("no `{k}` in the laptop line"))
    };
    let us = |k: &str| get(k).map(|v| v as f64 / 1000.0);
    let idle_s = get("idle_ns")? as f64 / 1e9;
    let mut values = vec![
        ("laptop.open_us", "us", us("open_ns")?),
        ("laptop.suspend_us", "us", us("suspend_ns")?),
        ("laptop.resume_us", "us", us("resume_ns")?),
        ("workload.agent_turn_us", "us", us("turn_ns")?),
        ("laptop.resume_turn_us", "us", us("resume_turn_ns")?),
        ("laptop.memory_bytes", "bytes", get("memory_bytes")? as f64),
        (
            "laptop.idle_wakeups_per_s",
            "/s",
            get("idle_wakeups")? as f64 / idle_s,
        ),
    ];
    if let Some(pct) = host_cpu_pct(&out.marks, "idle-start", "idle-end") {
        values.push(("laptop.idle_host_cpu_pct", "%", pct));
    }
    // Where a stalled phase of turns went (design D3 of
    // `steady-workload-timings`), not gated like every breakdown.
    for (phase, slow, max, late) in [
        (
            "turn",
            "breakdown.laptop.turn_slow_turns",
            "breakdown.laptop.turn_max_us",
            "breakdown.laptop.turn_wait_late_max_us",
        ),
        (
            "resume_turn",
            "breakdown.laptop.resume_turn_slow_turns",
            "breakdown.laptop.resume_turn_max_us",
            "breakdown.laptop.resume_turn_wait_late_max_us",
        ),
    ] {
        values.push((slow, "turns", get(&format!("{phase}_slow_turns"))? as f64));
        values.push((max, "us", us(&format!("{phase}_max_ns"))?));
        values.push((late, "us", us(&format!("{phase}_wait_late_max_ns"))?));
    }
    Ok(Laptop { values })
}

fn laptop(
    opts: &Options,
    vmm: Vmm,
    guest: &Guest,
    metrics: &mut Vec<Metric>,
    skipped: &mut Vec<(String, String)>,
) -> Result {
    let what = format!("laptop/{}", vmm.id());
    if let crate::hostnet::Network::None(why) =
        crate::hostnet::for_vmm(vmm, crate::hostnet::Servers::Tests)
    {
        skipped.push((what, why));
        return Ok(());
    }
    report::text(&format!("laptop workload on {}", vmm.id()));
    let idle_secs = if opts.soak { 60 } else { 2 };
    let run = RunOptions {
        stop_at_ready: false,
        timeout: RUN_TIMEOUT + Duration::from_secs(idle_secs.into()),
        limit: None,
        echo: false,
        accel: opts.accel,
        gdb: false,
        network: true,
        pci_card: false,
        cpus: LAPTOP_CPUS,
        pin: false,
        clear_buffers: false,
        memory_mib: LAPTOP_MEMORY_MIB,
        bench: Some(Bench::Laptop {
            idle_secs,
            llm_delay_ms: opts.llm_delay_ms,
        }),
        shard: None,
        selfcheck: None,
        control: false,
        broker: None,
        store: None,
        vsock: None,
        leave_free: true,
    };
    let mut samples: BTreeMap<(&str, &str), Vec<f64>> = BTreeMap::new();
    for _ in 0..opts.runs.clamp(1, 3) {
        let out = vmm::run(vmm, guest, run)?;
        if out.result == VmResult::Failed {
            return Err(failed("laptop", vmm, &out));
        }
        match parse_laptop(&out) {
            Ok(l) => {
                if let Some(line) = out.output.lines().find(|l| l.starts_with("rhizo-laptop ")) {
                    report::text(line);
                }
                for (name, unit, v) in l.values {
                    samples.entry((name, unit)).or_default().push(v);
                }
            }
            Err(why) if out.output.contains("rhizo-laptop skipped: ") => {
                skipped.push((what, why));
                return Ok(());
            }
            Err(why) => return Err(format!("{why}\n{}", failed("laptop", vmm, &out))),
        }
    }
    for ((name, unit), mut values) in samples {
        push(metrics, vmm, name, unit, &mut values);
    }
    Ok(())
}

/// Free bytes the host needs for the dataset's disk, whose blocks are written.
const DATASET_DISK: u64 = 2 << 30;

/// The bytes a process without privileges may still write under `dir`.
fn free_bytes(dir: &Path) -> std::io::Result<u64> {
    let dir = std::fs::File::open(dir)?;
    // SAFETY: a `statvfs` of zeros is a valid one.
    let mut found: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `dir` is open, and the call writes `found` alone.
    if unsafe { libc::fstatvfs(dir.as_raw_fd(), &mut found) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(found.f_bavail.saturating_mul(found.f_frsize))
}

/// The metrics of a `rhizo-dataset` line.
fn parse_dataset(output: &str) -> Option<[(&'static str, &'static str, f64); 6]> {
    let f = fields(output, "rhizo-dataset ")?;
    let us = |k: &str| Some(*f.get(k)? as f64 / 1e3);
    let mib_s = |mib: f64, k: &str| Some(mib * 1e9 / *f.get(k)? as f64);
    Some([
        (
            "volume.dataset_copy_bytes",
            "bytes",
            *f.get("copy_bytes")? as f64,
        ),
        ("volume.dataset_copy_us", "us", us("copy_ns")?),
        ("volume.dataset_plain_copy_us", "us", us("plain_copy_ns")?),
        (
            "volume.dataset_read_mib_s",
            "MiB/s",
            mib_s(1024.0, "read_ns")?,
        ),
        (
            "volume.write_cached_mib_s",
            "MiB/s",
            mib_s(256.0, "write_cached_ns")?,
        ),
        (
            "volume.write_small_cache_mib_s",
            "MiB/s",
            mib_s(256.0, "write_small_ns")?,
        ),
    ])
}

/// 100 copies of a template that holds a volume of 1 GiB (design D10 of
/// `add-volumes`), one boot on the first VMM there is: memory does not depend
/// on the VMM, and a run writes 1.5 GiB.
pub fn dataset(
    opts: &Options,
    metrics: &mut Vec<Metric>,
    skipped: &mut Vec<(String, String)>,
) -> Result {
    let there = |vmm: &&Vmm| vmm.unavailable_reason(opts.accel).is_none();
    let Some(&vmm) = opts.vmms.iter().find(there) else {
        skipped.push(("volume.dataset_*".into(), "no VMM available".into()));
        return Ok(());
    };
    let dir = crate::tools::dir()?;
    let free = free_bytes(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if free < DATASET_DISK {
        let why = format!("{} has {} MiB free, not 2048", dir.display(), free >> 20);
        skipped.push(("volume.dataset_*".into(), why));
        return Ok(());
    }
    report::text(&format!("dataset workload on {}", vmm.id()));
    let guest = Guest::Rhizo(build_kernel(Profile::Release, &["bench-cell"])?);
    let run = RunOptions {
        stop_at_ready: false,
        timeout: 4 * RUN_TIMEOUT,
        limit: None,
        echo: false,
        accel: opts.accel,
        gdb: false,
        network: false,
        pci_card: false,
        cpus: 1,
        pin: false,
        clear_buffers: false,
        memory_mib: DATASET_MEMORY_MIB,
        bench: Some(Bench::Dataset),
        shard: None,
        selfcheck: None,
        control: false,
        broker: None,
        store: None,
        vsock: None,
        leave_free: true,
    };
    let from = std::time::Instant::now();
    let out = vmm::run(vmm, &guest, run)?;
    let line = parse_dataset(&out.output).filter(|_| out.result != VmResult::Failed);
    let line = line.ok_or_else(|| failed("dataset", vmm, &out))?;
    report::text(&format!("dataset: {:.1} s", from.elapsed().as_secs_f64()));
    let said = out.output.lines().find(|l| l.starts_with("rhizo-dataset "));
    report::text(said.unwrap_or_default());
    for (name, unit, value) in line {
        push(metrics, vmm, name, unit, &mut [value]);
    }
    Ok(())
}

/// The figures of one server run (design D2) and its out-of-memory checks
/// (design D3).
fn parse_server(
    out: &VmRun,
) -> std::result::Result<Vec<(&'static str, &'static str, f64)>, String> {
    let f = fields(&out.output, "rhizo-server ").ok_or("no `rhizo-server` line")?;
    let get = |k: &str| {
        f.get(k)
            .copied()
            .ok_or(format!("no `{k}` in the server line"))
    };
    let oom = fields(&out.output, "rhizo-oom ").ok_or("no `rhizo-oom` line")?;
    let clean = [
        "spawn_refused",
        "fork_refused",
        "resume_refused",
        "hog_enomem",
    ]
    .iter()
    .all(|k| oom.get(*k) == Some(&1))
        && oom.get("leaked_bytes") == Some(&0);
    if !clean {
        return Err(format!(
            "memory running out was not refused cleanly: {:?}",
            out.output.lines().find(|l| l.starts_with("rhizo-oom "))
        ));
    }
    let us = |k: &str| get(k).map(|v| v as f64 / 1000.0);
    let elapsed_s = get("elapsed_ns")? as f64 / 1e9;
    let woken = get("io_woken")?;
    let wasted = 100.0 * get("io_wasted")? as f64 / woken.max(1) as f64;
    // Host operations at the target count, where the breakdown has them.
    let breakdown = fields(&out.output, "rhizo-server-breakdown ").unwrap_or_default();
    let host_ops = [
        ("density.suspend_us", "suspend_ns"),
        ("density.fork_us", "fork_ns"),
        ("density.kill_us", "kill_ns"),
    ]
    .into_iter()
    .filter_map(|(name, k)| Some((name, "us", *breakdown.get(k)? as f64 / 1000.0)));
    let mut values = vec![
        ("density.cells", "cells", get("cells")? as f64),
        ("density.cell_bytes", "bytes", get("per_cell_bytes")? as f64),
        ("density.ops_per_s", "ops/s", get("ops")? as f64 / elapsed_s),
        ("density.sched_p50_us", "us", us("sched_p50_ns")?),
        ("density.sched_p99_us", "us", us("sched_p99_ns")?),
        ("density.sched_p999_us", "us", us("sched_p999_ns")?),
        ("density.wake_p50_us", "us", us("wake_p50_ns")?),
        ("density.wake_p99_us", "us", us("wake_p99_ns")?),
        ("density.wake_p999_us", "us", us("wake_p999_ns")?),
        (
            "density.syscall_p50_ns",
            "ns",
            get("syscall_p50_ns")? as f64,
        ),
        (
            "density.syscall_p99_ns",
            "ns",
            get("syscall_p99_ns")? as f64,
        ),
        (
            "density.syscall_p999_ns",
            "ns",
            get("syscall_p999_ns")? as f64,
        ),
        ("density.wasted_wakeups_pct", "%", wasted),
        ("density.oom_cells", "cells", oom["cells"] as f64),
        (
            "density.oom_heap_kept_bytes",
            "bytes",
            *oom.get("heap_kept_bytes")
                .ok_or("no `heap_kept_bytes` in the out-of-memory line")? as f64,
        ),
    ];
    values.extend(host_ops);
    Ok(values)
}

fn server(opts: &Options, vmm: Vmm, guest: &Guest, metrics: &mut Vec<Metric>) -> Result {
    report::text(&format!("server workload on {}", vmm.id()));
    let secs: u16 = if opts.soak { 600 } else { 3 };
    let run = RunOptions {
        stop_at_ready: false,
        timeout: RUN_TIMEOUT + Duration::from_secs(secs.into()),
        limit: None,
        echo: false,
        accel: opts.accel,
        gdb: false,
        network: false,
        pci_card: false,
        cpus: opts.cpus,
        pin: false,
        clear_buffers: false,
        memory_mib: SERVER_MEMORY_MIB,
        bench: Some(Bench::Server {
            cells: opts.cells,
            secs,
        }),
        shard: None,
        selfcheck: None,
        control: false,
        broker: None,
        store: None,
        vsock: None,
        leave_free: true,
    };
    let runs = if opts.soak { 1 } else { opts.runs.clamp(1, 3) };
    let mut samples: BTreeMap<(&str, &str), Vec<f64>> = BTreeMap::new();
    for _ in 0..runs {
        let out = vmm::run(vmm, guest, run)?;
        if out.result == VmResult::Failed {
            return Err(failed("server", vmm, &out));
        }
        let values =
            parse_server(&out).map_err(|why| format!("{why}\n{}", failed("server", vmm, &out)))?;
        for line in out
            .output
            .lines()
            .filter(|l| l.starts_with("rhizo-server") || l.starts_with("rhizo-oom"))
        {
            report::text(line);
        }
        for (name, unit, v) in values {
            samples.entry((name, unit)).or_default().push(v);
        }
    }
    for ((name, unit), mut values) in samples {
        if name == "density.cells" {
            // The same at every run: memory and the target decide it.
            metrics.push(Metric {
                vmm: Some(vmm.id().into()),
                ..deterministic(name, unit, values[0])
            });
        } else {
            push(metrics, vmm, name, unit, &mut values);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(output: &str, marks: Vec<Mark>) -> VmRun {
        VmRun {
            result: VmResult::Passed,
            output: output.into(),
            time_to_ready: None,
            ready_cycles: None,
            marks,
        }
    }

    fn mark(name: &str, ms: u64, cpu_ms: u64) -> Mark {
        Mark {
            name: name.into(),
            at: Duration::from_millis(ms),
            cpu_ns: Some(cpu_ms * 1_000_000),
            pss_bytes: None,
        }
    }

    #[test]
    fn dataset_line_is_parsed() {
        let line = "x\nrhizo-dataset copy_bytes=778 plain_bytes=9 copy_ns=7500 \
                    plain_copy_ns=4500 read_ns=2000000000 write_small_ns=1000000000 \
                    write_cached_ns=500000000\n";
        let values = parse_dataset(line).expect("whole").map(|(_, _, v)| v);
        assert_eq!(values, [778.0, 7.5, 4.5, 512.0, 512.0, 256.0]);
        assert_eq!(parse_dataset("rhizo-dataset copy_bytes=778\n"), None);
        assert_eq!(parse_dataset("rhizo-dataset skipped: no disk\n"), None);
    }

    #[test]
    fn laptop_line_and_marks_give_the_metrics() {
        let out = run(
            "rhizo-mark idle-start\nrhizo-mark idle-end\n\
             rhizo-laptop agents=50 suspended=45 open_ns=30000 suspend_ns=900000 \
             resume_ns=2000 turn_ns=150000 resume_turn_ns=400000 memory_bytes=60000000 \
             template_bytes=1200000 live_bytes=40000 snapshot_bytes=1100000 \
             idle_ns=2000000000 idle_wakeups=4 turn_slow_turns=12 turn_max_ns=2100000 \
             turn_wait_late_max_ns=1900000 resume_turn_slow_turns=0 resume_turn_max_ns=600000 \
             resume_turn_wait_late_max_ns=3000\n",
            vec![mark("idle-start", 1000, 50), mark("idle-end", 3000, 60)],
        );
        let l = parse_laptop(&out).unwrap();
        let get = |name: &str| l.values.iter().find(|v| v.0 == name).map(|v| v.2);
        assert_eq!(get("laptop.open_us"), Some(30.0));
        assert_eq!(get("workload.agent_turn_us"), Some(150.0));
        assert_eq!(get("laptop.resume_us"), Some(2.0));
        assert_eq!(get("laptop.memory_bytes"), Some(60_000_000.0));
        assert_eq!(get("laptop.idle_wakeups_per_s"), Some(2.0));
        assert_eq!(get("laptop.idle_host_cpu_pct"), Some(0.5));
        assert_eq!(get("breakdown.laptop.turn_slow_turns"), Some(12.0));
        assert_eq!(get("breakdown.laptop.turn_max_us"), Some(2100.0));
        assert_eq!(get("breakdown.laptop.turn_wait_late_max_us"), Some(1900.0));
        assert_eq!(get("breakdown.laptop.resume_turn_slow_turns"), Some(0.0));
        assert_eq!(
            get("breakdown.laptop.resume_turn_wait_late_max_us"),
            Some(3.0)
        );
    }

    #[test]
    fn laptop_line_without_its_stall_figures_is_refused() {
        let out = run(
            "rhizo-laptop agents=50 suspended=45 open_ns=30000 suspend_ns=900000 \
             resume_ns=2000 turn_ns=150000 resume_turn_ns=400000 memory_bytes=60000000 \
             idle_ns=2000000000 idle_wakeups=4\n",
            vec![],
        );
        assert_eq!(
            parse_laptop(&out),
            Err("no `turn_slow_turns` in the laptop line".to_string())
        );
    }

    #[test]
    fn a_skipped_laptop_run_says_why() {
        let out = run(
            "rhizo-laptop skipped: no fake model server (llm=)\n",
            vec![],
        );
        assert_eq!(
            parse_laptop(&out),
            Err("no fake model server (llm=)".to_string())
        );
    }

    #[test]
    fn host_cpu_needs_both_marks_and_proc() {
        let marks = vec![mark("idle-start", 0, 0), mark("idle-end", 2000, 20)];
        assert_eq!(host_cpu_pct(&marks, "idle-start", "idle-end"), Some(1.0));
        assert_eq!(host_cpu_pct(&marks[..1], "idle-start", "idle-end"), None);
        let mut no_proc = marks;
        no_proc[1].cpu_ns = None;
        assert_eq!(host_cpu_pct(&no_proc, "idle-start", "idle-end"), None);
    }

    const SERVER: &str = "rhizo-server target=10000 cells=10000 limit=none \
        per_cell_bytes=40000 fill_ns=1 ops=150000 elapsed_ns=3000000000 unfinished=0 \
        sched_p50_ns=2000 sched_p99_ns=90000 sched_p999_ns=400000 wake_p50_ns=3000 \
        wake_p99_ns=120000 wake_p999_ns=900000 syscall_p50_ns=300 syscall_p99_ns=5000 \
        syscall_p999_ns=20000 io_woken=4000 io_wasted=1000\n";

    #[test]
    fn server_line_gives_the_density_metrics() {
        let out = run(
            &format!(
                "{SERVER}rhizo-oom cells=25000 spawn_refused=1 fork_refused=1 \
                 resume_refused=1 hog_enomem=1 leaked_bytes=0 heap_peak_bytes=9000000 \
                 heap_kept_bytes=8192\n"
            ),
            vec![],
        );
        let values = parse_server(&out).unwrap();
        let get = |name: &str| values.iter().find(|v| v.0 == name).map(|v| v.2);
        assert_eq!(get("density.cells"), Some(10000.0));
        assert_eq!(get("density.ops_per_s"), Some(50000.0));
        assert_eq!(get("density.wake_p99_us"), Some(120.0));
        assert_eq!(get("density.sched_p999_us"), Some(400.0));
        assert_eq!(get("density.syscall_p99_ns"), Some(5000.0));
        assert_eq!(get("density.oom_cells"), Some(25000.0));
        assert_eq!(get("density.oom_heap_kept_bytes"), Some(8192.0));
        assert_eq!(get("density.wasted_wakeups_pct"), Some(25.0));
    }

    #[test]
    fn server_breakdown_gives_the_host_operations() {
        let out = run(
            &format!(
                "{SERVER}rhizo-server-breakdown elapsed_ns=1 host_ops=900 suspend_ns=130000 \
                 resume_ns=8000 fork_ns=30000 kill_ns=25000 sched_max_ns=1\n\
                 rhizo-oom cells=25000 spawn_refused=1 fork_refused=1 resume_refused=1 \
                 hog_enomem=1 leaked_bytes=0 heap_kept_bytes=0\n"
            ),
            vec![],
        );
        let values = parse_server(&out).unwrap();
        let get = |name: &str| values.iter().find(|v| v.0 == name).map(|v| v.2);
        assert_eq!(get("density.suspend_us"), Some(130.0));
        assert_eq!(get("density.fork_us"), Some(30.0));
        assert_eq!(get("density.kill_us"), Some(25.0));
    }

    #[test]
    fn unclean_out_of_memory_fails_the_run() {
        for oom in [
            "rhizo-oom cells=9 spawn_refused=0 fork_refused=1 resume_refused=1 hog_enomem=1 \
             leaked_bytes=0",
            "rhizo-oom cells=9 spawn_refused=1 fork_refused=1 resume_refused=1 hog_enomem=1 \
             leaked_bytes=4096",
            "",
        ] {
            let out = run(&format!("{SERVER}{oom}\n"), vec![]);
            assert!(parse_server(&out).is_err(), "{oom}");
        }
    }
}
