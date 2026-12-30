//! `cargo xtask bench`: boot benchmarks, baseline gate and README chart
//! (design decisions D7 and D8).

use crate::report::{self, Failure};
use crate::vmm::{self, Accel, Guest, RunOptions, VmResult, Vmm};
use crate::{Profile, Result, build_kernel, refguest, tools, workspace_root};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

const BASELINE: &str = "bench/baseline.json";
const README_START: &str = "<!-- bench:start -->";
const README_END: &str = "<!-- bench:end -->";
pub(crate) const RUN_TIMEOUT: Duration = Duration::from_secs(60);

/// Metrics whose value does not depend on machine noise.
const DETERMINISTIC: [&str; 4] = [
    "image.size_bytes",
    "memory.kernel_pt_frames",
    "cell.pt_frames",
    "density.cells",
];

/// Metrics for which higher is better (every other metric: lower is).
const HIGHER_IS_BETTER: [&str; 11] = [
    "control.published_down_mib_s",
    "control.published_up_mib_s",
    "density.cells",
    "density.ops_per_s",
    "density.oom_cells",
    "density.returned_bytes",
    "volume.dataset_read_mib_s",
    "volume.read_mib_s",
    "volume.write_cached_mib_s",
    "volume.write_mib_s",
    "volume.write_small_cache_mib_s",
];

/// Metrics reported and never gated, whatever the baseline holds: the
/// bandwidth of a timing channel between domains is a figure to publish,
/// not a speed (spec `benchmarks`, containment metrics).
const REPORTED_ONLY: [&str; 1] = ["covert."];

/// A reference workload measured alone (`--workload`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Only {
    Laptop,
    Server,
    /// Copies of a template that holds a volume of 1 GiB.
    Dataset,
    /// The Node.js workload (change `add-node-workload`).
    Node,
    /// The control plane's figures (change `measure-control-path`).
    Control,
}

/// Options for `cargo xtask bench`.
#[derive(Debug)]
pub struct Options {
    pub runs: usize,
    pub vmms: Vec<Vmm>,
    pub accel: Accel,
    pub env: String,
    pub output: Option<PathBuf>,
    /// Stored results to use instead of measuring: one file, or one per
    /// architecture (`--from` repeated), merged.
    pub from: Vec<PathBuf>,
    pub check: bool,
    pub update_baseline: bool,
    /// With `update_baseline`: create this runner class's baselines instead
    /// of the default ones (change `bench-runner-class`).
    pub class: Option<String>,
    /// Learn this runner class's baselines and tight gates from several
    /// runs on it, one per `--from` (change `bench-class-gates`).
    pub learn_class: Option<String>,
    pub readme: bool,
    pub reference: bool,
    /// Also count instructions under QEMU with `-icount` (spec `profiling`).
    pub icount: bool,
    /// Measure only the instruction counts under `-icount`.
    pub icount_only: bool,
    /// Only run the cell benchmarks once, and fail if one gave no figure:
    /// pull requests run them so, gating no time.
    pub cells_only: bool,
    /// Measure only this reference workload.
    pub workload: Option<Only>,
    /// The long versions of the workloads (the weekly soak).
    pub soak: bool,
    /// How long the fake model server waits before it answers.
    pub llm_delay_ms: u32,
    /// Cells the server workload aims for.
    pub cells: u16,
    /// Virtual CPUs of the server VM (1 for the stored figures).
    pub cpus: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            runs: 20,
            vmms: Vmm::for_arch(crate::arch::current()).to_vec(),
            accel: Accel::Auto,
            env: "local".into(),
            output: None,
            from: Vec::new(),
            check: false,
            update_baseline: false,
            class: None,
            learn_class: None,
            readme: false,
            reference: true,
            icount: true,
            icount_only: false,
            cells_only: false,
            workload: None,
            soak: false,
            llm_delay_ms: 0,
            cells: 10_000,
            cpus: 1,
        }
    }
}

impl Options {
    /// Parses `bench` arguments.
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut o = Self::default();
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
                        .map_err(|_| "--runs needs a positive number".to_string())?;
                    if o.runs == 0 {
                        return Err("--runs needs a positive number".into());
                    }
                }
                "--vmm" => {
                    o.vmms = value("--vmm")?
                        .split(',')
                        .map(Vmm::parse)
                        .collect::<Result<_>>()?;
                }
                "--accel" => o.accel = Accel::parse(&value("--accel")?)?,
                "--env" => o.env = value("--env")?,
                "--output" => o.output = Some(PathBuf::from(value("--output")?)),
                "--from" => o.from.push(PathBuf::from(value("--from")?)),
                "--check" => o.check = true,
                "--update-baseline" => o.update_baseline = true,
                "--class" => o.class = Some(value("--class")?),
                "--learn-class" => o.learn_class = Some(value("--learn-class")?),
                "--readme" => o.readme = true,
                "--no-reference" => o.reference = false,
                "--no-icount" => o.icount = false,
                "--icount-only" => o.icount_only = true,
                "--cells-only" => (o.cells_only, o.runs) = (true, 1),
                "--workload" => {
                    o.workload = Some(match value("--workload")?.as_str() {
                        "laptop" => Only::Laptop,
                        "server" => Only::Server,
                        "dataset" => Only::Dataset,
                        "node" => Only::Node,
                        "control" => Only::Control,
                        other => {
                            return Err(format!(
                                "unknown workload `{other}` (expected laptop, server, dataset, \
                                 node or control)"
                            ));
                        }
                    });
                }
                "--soak" => o.soak = true,
                "--llm-delay-ms" => {
                    o.llm_delay_ms = value("--llm-delay-ms")?
                        .parse()
                        .map_err(|_| "--llm-delay-ms needs a number".to_string())?;
                }
                "--cells" => {
                    o.cells = value("--cells")?
                        .parse()
                        .ok()
                        .filter(|&n| n > 0)
                        .ok_or("--cells needs a number from 1 to 65535")?;
                }
                "--cpus" => {
                    o.cpus = value("--cpus")?
                        .parse()
                        .ok()
                        .filter(|n| (1..=crate::SMP_CPUS).contains(n))
                        .ok_or(format!(
                            "--cpus needs a number from 1 to {}",
                            crate::SMP_CPUS
                        ))?;
                }
                other => return Err(format!("unknown bench option `{other}`")),
            }
        }
        if o.class.is_some() && !o.update_baseline {
            return Err("--class only goes with --update-baseline".into());
        }
        if o.learn_class.is_some()
            && (o.check || o.update_baseline || o.readme || o.from.len() < LEARN_RUNS)
        {
            return Err(format!(
                "--learn-class takes at least {LEARN_RUNS} runs (`--from` each), and goes \
                 without --check, --update-baseline and --readme"
            ));
        }
        if o.cells_only && (o.check || o.update_baseline) {
            return Err("--cells-only gates no time: not with --check or --update-baseline".into());
        }
        if o.cpus != 1 && (o.check || o.update_baseline) {
            // The baselines hold the server run on 1 CPU.
            return Err("--cpus is for local runs: not with --check or --update-baseline".into());
        }
        Ok(o)
    }
}

/// One measured metric.
#[derive(Debug, Clone, PartialEq)]
pub struct Metric {
    pub name: String,
    pub guest: String,
    pub vmm: Option<String>,
    pub unit: String,
    pub median: f64,
    pub p90: f64,
    pub runs: usize,
    /// What each boot read, in the order of the boots, for the metrics of
    /// [`LOWEST_OF_BOOTS`]; empty for the others.
    pub boots: Vec<f64>,
}

/// Timings with two levels whose cause is known and is not the kernel's: a
/// boot is on one or the other, so the median of the boots falls on either
/// or between them. Their baselines hold the lowest boot's value and the
/// gate compares it with the run's. A metric that is only noisy does not
/// belong here (bench/README.md, "Figures with two levels").
const LOWEST_OF_BOOTS: [&str; 4] = [
    "cell.switch_untagged_ns",
    "chat.turn_us",
    "workload.agent_cpython_model_us",
    "workload.agent_cpython_turn_us",
];

impl Metric {
    /// The value the gate compares: the median, or the lowest boot's for a
    /// metric of [`LOWEST_OF_BOOTS`].
    pub fn gated(&self) -> f64 {
        self.boots
            .iter()
            .copied()
            .reduce(f64::min)
            .unwrap_or(self.median)
    }

    /// Key used in the baseline: `name`, or `name/guest/vmm`.
    pub fn key(&self) -> String {
        match &self.vmm {
            Some(vmm) => format!("{}/{}/{}", self.name, self.guest, vmm),
            None => self.name.clone(),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "name": self.name, "guest": self.guest, "vmm": self.vmm, "unit": self.unit,
            "median": self.median, "p90": self.p90, "runs": self.runs,
            "boots": self.boots,
        })
    }

    fn from_json(v: &Value) -> Result<Self> {
        let s = |k: &str| v[k].as_str().map(str::to_string);
        let f = |k: &str| {
            v[k].as_f64()
                .ok_or_else(|| format!("metric field `{k}` missing"))
        };
        Ok(Self {
            name: s("name").ok_or("metric name missing")?,
            guest: s("guest").unwrap_or_else(|| "rhizo".into()),
            vmm: s("vmm"),
            unit: s("unit").unwrap_or_default(),
            median: f("median")?,
            p90: f("p90")?,
            runs: v["runs"].as_u64().unwrap_or(1) as usize,
            boots: v["boots"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_f64)
                .collect(),
        })
    }
}

/// Median and 90th percentile of `values` (nearest-rank).
pub fn summarize(values: &mut [f64]) -> (f64, f64) {
    assert!(!values.is_empty(), "no samples");
    values.sort_by(f64::total_cmp);
    let n = values.len();
    let median = if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    };
    let rank = ((0.9 * n as f64).ceil() as usize).clamp(1, n);
    (median, values[rank - 1])
}

/// Results of a benchmark session.
#[derive(Debug)]
pub struct Results {
    pub environment: String,
    pub date: String,
    pub kvm: bool,
    pub metrics: Vec<Metric>,
    pub skipped: Vec<(String, String)>,
    /// The machine that measured them; `None` in results stored before
    /// change `bench-runner-class`.
    pub runner: Option<Runner>,
}

impl Results {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "environment": self.environment,
            "date": self.date,
            "kvm": self.kvm,
            "runner": self.runner.as_ref().map(Runner::to_json),
            "metrics": self.metrics.iter().map(Metric::to_json).collect::<Vec<_>>(),
            "skipped": self.skipped.iter()
                .map(|(vmm, reason)| json!({"vmm": vmm, "reason": reason}))
                .collect::<Vec<_>>(),
        })
    }

    /// Adds the metrics of another run, such as the AArch64 job's
    /// instruction counts next to the x86_64 benchmarks; this run's
    /// environment, date, KVM label and runner stay. A metric both runs measured is
    /// an error: which one the README shows would be arbitrary.
    fn merge(&mut self, other: Results) -> Result {
        if let Some(m) = other
            .metrics
            .iter()
            .find(|m| self.metrics.iter().any(|n| n.key() == m.key()))
        {
            return Err(format!("both results files measure {}", m.key()));
        }
        self.metrics.extend(other.metrics);
        self.skipped.extend(other.skipped);
        Ok(())
    }

    fn from_json(v: &Value) -> Result<Self> {
        Ok(Self {
            environment: v["environment"].as_str().unwrap_or("unknown").into(),
            date: v["date"].as_str().unwrap_or("unknown").into(),
            kvm: v["kvm"].as_bool().unwrap_or(false),
            runner: v["runner"]
                .is_object()
                .then(|| Runner::from_json(&v["runner"])),
            metrics: v["metrics"]
                .as_array()
                .ok_or("results have no `metrics` array")?
                .iter()
                .map(Metric::from_json)
                .collect::<Result<_>>()?,
            skipped: v["skipped"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|s| {
                            let field = |k: &str| s[k].as_str().unwrap_or_default().to_string();
                            (field("vmm"), field("reason"))
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

/// The machine a benchmark ran on (change `bench-runner-class`): hosted
/// runners land on hardware classes of very different speed, and a timing
/// is compared with the baselines of its own class where it has some.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Runner {
    /// `model name` of `/proc/cpuinfo` (on AArch64, which has none, the
    /// CPU implementer and part).
    pub model_name: String,
    pub cpu_family: String,
    pub model: String,
    pub stepping: String,
    pub microcode: String,
    /// Logical CPUs of the host.
    pub cores: usize,
    pub kvm: bool,
    /// Whether a guest saw performance counters (`None`: no guest ran the
    /// cell benchmarks).
    pub guest_pmu: Option<bool>,
    /// The TSC frequency the host's kernel found at boot, where its log is
    /// readable.
    pub tsc_mhz: Option<f64>,
    /// The host's memory latency ([`mem_latency_ns`]), measured before the
    /// benchmarks; `None` when not measured (`--icount-only`, older results).
    pub mem_latency_ns: Option<f64>,
}

impl Runner {
    /// The first CPU's identity in `/proc/cpuinfo`, and the number of CPUs.
    fn from_cpuinfo(cpuinfo: &str) -> Self {
        let field = |key: &str| {
            cpuinfo
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.trim() == key)
                .map(|(_, v)| v.trim().to_string())
                .unwrap_or_default()
        };
        let mut model_name = field("model name");
        if model_name.is_empty() {
            let (implementer, part) = (field("CPU implementer"), field("CPU part"));
            if !implementer.is_empty() {
                model_name = format!("CPU implementer {implementer} part {part}");
            }
        }
        Self {
            model_name,
            cpu_family: field("cpu family"),
            model: field("model"),
            stepping: field("stepping"),
            microcode: field("microcode"),
            cores: cpuinfo
                .lines()
                .filter(|l| l.split(':').next().map(str::trim) == Some("processor"))
                .count(),
            ..Self::default()
        }
    }

    /// The class key: the model name, normalized ([`class_key`]).
    pub fn class(&self) -> String {
        class_key(&self.model_name)
    }

    fn to_json(&self) -> Value {
        json!({
            "class": self.class(), "model_name": self.model_name,
            "cpu_family": self.cpu_family, "model": self.model, "stepping": self.stepping,
            "microcode": self.microcode, "cores": self.cores, "kvm": self.kvm,
            "guest_pmu": self.guest_pmu, "tsc_mhz": self.tsc_mhz,
            "mem_latency_ns": self.mem_latency_ns,
        })
    }

    fn from_json(v: &Value) -> Self {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Self {
            model_name: s("model_name"),
            cpu_family: s("cpu_family"),
            model: s("model"),
            stepping: s("stepping"),
            microcode: s("microcode"),
            cores: v["cores"].as_u64().unwrap_or(0) as usize,
            kvm: v["kvm"].as_bool().unwrap_or(false),
            guest_pmu: v["guest_pmu"].as_bool(),
            tsc_mhz: v["tsc_mhz"].as_f64(),
            mem_latency_ns: v["mem_latency_ns"].as_f64(),
        }
    }
}

/// A CPU model name as a baseline key: lower case, `(R)` and `(TM)`
/// dropped, every run of characters other than ASCII letters and digits
/// one `-` (`Intel(R) Xeon(R) Platinum 8370C CPU @ 2.80GHz` is
/// `intel-xeon-platinum-8370c-cpu-2-80ghz`). Empty when the model is
/// unknown.
pub fn class_key(model_name: &str) -> String {
    let lower = model_name
        .to_lowercase()
        .replace("(r)", "")
        .replace("(tm)", "");
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Whether a guest had performance counters: their counts are `_insns`
/// metrics on a VMM not under `-icount`; a `pmu/<vmm>` skip says a guest
/// had none.
fn guest_pmu(metrics: &[Metric], skipped: &[(String, String)]) -> Option<bool> {
    if metrics.iter().any(|m| {
        m.name.ends_with("_insns") && m.vmm.as_deref().is_some_and(|v| !v.ends_with("-icount"))
    }) {
        Some(true)
    } else if skipped.iter().any(|(what, _)| what.starts_with("pmu/")) {
        Some(false)
    } else {
        None
    }
}

/// The host kernel's log, read directly or through password-less `sudo`
/// (as for the tap devices); empty when neither works.
fn boot_log() -> String {
    [&["dmesg"][..], &["sudo", "-n", "dmesg"]]
        .iter()
        .find_map(|argv| {
            Command::new(argv[0])
                .args(&argv[1..])
                .stderr(std::process::Stdio::null())
                .output()
                .ok()
                .filter(|o| o.status.success() && !o.stdout.is_empty())
        })
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// The TSC frequency in a Linux kernel log: the refined calibration when
/// there is one, else the frequency detected at boot.
fn tsc_mhz(log: &str) -> Option<f64> {
    let after = |marker: &str| {
        log.lines().find_map(|l| {
            let rest = &l[l.find(marker)? + marker.len()..];
            rest.split_whitespace().next()?.parse::<f64>().ok()
        })
    };
    after("Refined TSC clocksource calibration: ").or_else(|| after("tsc: Detected "))
}

/// Entry point for `cargo xtask bench`.
pub fn cmd(opts: &Options) -> Result {
    if let Some(class) = &opts.learn_class {
        let runs = opts
            .from
            .iter()
            .map(|p| load_results(p))
            .collect::<Result<Vec<_>>>()?;
        let mut baseline = load_baseline()?;
        learn_class(&mut baseline, &opts.env, class, &runs)?;
        let text = serde_json::to_string_pretty(&baseline).expect("serializable");
        fs::write(baseline_path(), text + "\n")
            .map_err(|e| format!("cannot write baseline: {e}"))?;
        report::text(&format!(
            "runner class `{class}` learned from {} runs into `{}` in {BASELINE}: a baseline \
             change, which needs the owner's approval in its pull request",
            runs.len(),
            opts.env
        ));
        return Ok(());
    }
    let results = match opts.from.split_first() {
        Some((first, rest)) => {
            let mut results = load_results(first)?;
            for path in rest {
                results.merge(load_results(path)?)?;
            }
            results
        }
        None => measure(opts)?,
    };
    print_table(&results);

    if let Some(path) = &opts.output {
        let text = serde_json::to_string_pretty(&results.to_json()).expect("serializable");
        fs::write(path, text + "\n")
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        report::text(&format!("results written to {}", path.display()));
    }
    let sound = no_panics(&results);
    if opts.update_baseline && sound.is_ok() {
        update_baseline(&opts.env, opts.class.as_deref(), &results)?;
    }
    if opts.readme && sound.is_ok() {
        update_readme(&results)?;
    }
    let gate = match opts.check {
        true => check_baseline(&opts.env, &results),
        false => Ok(()),
    };
    match (sound, gate) {
        (Err(panics), Err(gate)) => Err(format!("{panics}\n{gate}")),
        (sound, gate) => sound.and(gate),
    }
}

/// Fails if a step was skipped because its guest panicked: that is the
/// kernel's failure, whatever the gate says of the figures it lost.
fn no_panics(results: &Results) -> Result {
    let panics: Vec<String> = results
        .skipped
        .iter()
        .filter_map(|(what, console)| {
            let (at, why) = match report::panic_location(console) {
                Some(found) => found,
                None => report::exception_location(console).map(|(why, at)| (at, why))?,
            };
            let failure = Failure::new("bench", format!("the guest panicked: {what}"));
            Some(failure.location(at).actual(why).into_error())
        })
        .collect();
    match panics.is_empty() {
        true => Ok(()),
        false => Err(panics.join("\n")),
    }
}

fn load_results(path: &std::path::Path) -> Result<Results> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let value = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not valid JSON: {e}", path.display()))?;
    Results::from_json(&value)
}

fn measure(opts: &Options) -> Result<Results> {
    // Before the benchmarks; instruction counts alone need no timings.
    let mem = (!opts.icount_only).then(mem_latency_ns);
    if opts.workload.is_some() || opts.icount_only || opts.cells_only {
        let (mut metrics, mut skipped) = (Vec::new(), Vec::new());
        if opts.cells_only {
            measure_cells(opts, &mut metrics, &mut skipped)?;
            let before = skipped.len();
            crate::workloads::dataset(opts, &mut metrics, &mut skipped)?;
            if let Some((what, why)) = skipped.get(before) {
                return Err(format!("not measured: {what}: {why}"));
            }
        } else if opts.icount_only {
            crate::profile::measure_icount(&mut metrics, &mut skipped)?;
        } else if opts.workload == Some(Only::Node) {
            measure_runtime(opts, &mut metrics, &mut skipped, &NODE)?;
        } else if opts.workload == Some(Only::Control) {
            crate::control::measure(&opts.vmms, opts.accel, &mut metrics, &mut skipped)?;
        } else {
            crate::workloads::measure(opts, &mut metrics, &mut skipped)?;
        }
        return Ok(finish(opts, metrics, skipped, mem));
    }
    let kernel = build_kernel(Profile::Release, &[])?;
    let size = fs::metadata(&kernel)
        .map_err(|e| format!("cannot stat {}: {e}", kernel.display()))?
        .len() as f64;

    let mut metrics = vec![deterministic("image.size_bytes", "bytes", size)];
    let mut skipped = Vec::new();
    let mut pt_frames = None;

    let reference = if opts.reference {
        match (tools::reference_kernel(), refguest::write_initramfs()) {
            (Ok(kernel), Ok(initramfs)) => Some(Guest::ReferenceLinux { kernel, initramfs }),
            (Err(e), _) | (_, Err(e)) => {
                skipped.push(("reference-linux".into(), e));
                None
            }
        }
    } else {
        None
    };

    for &vmm in &opts.vmms {
        if let Some(reason) = vmm.unavailable_reason(opts.accel) {
            report::text(&format!("skipping {}: {reason}", vmm.id()));
            skipped.push((vmm.id().into(), reason));
            continue;
        }
        let rhizo = Guest::Rhizo(kernel.clone());
        match sample(vmm, &rhizo, opts.runs, opts.accel) {
            Ok(s) => {
                pt_frames = pt_frames.or(s.pt_frames);
                metrics.extend(s.metrics("rhizo", vmm));
            }
            Err(e) => skipped.push((vmm.id().into(), e)),
        }
        if let Some(reference) = &reference {
            let kvm = vmm::kvm_available() && opts.accel != Accel::Tcg;
            if crate::arch::current() == crate::arch::Arch::Aarch64 && vmm != Vmm::Firecracker {
                // Firecracker's arm64 CI kernel has no PL011 driver, the UART
                // of QEMU virt and Cloud Hypervisor, so it has no console there.
                skipped.push((
                    format!("linux/{}", vmm.id()),
                    "the arm64 reference kernel has no PL011 driver (known issue, see \
                     bench/README.md)"
                        .into(),
                ));
                continue;
            }
            if vmm == Vmm::QemuMicrovm {
                // Observed with and without KVM: the reference kernel often
                // resets right after KASLR setup on QEMU microvm, before /init.
                // Until that is understood, no number is better than noise.
                skipped.push((
                    "linux/qemu-microvm".into(),
                    "the reference Linux kernel resets before /init on QEMU microvm \
                     (known issue, see bench/README.md)"
                        .into(),
                ));
                continue;
            }
            // Linux boots slowly under emulation; keep local runs short.
            let runs = if kvm { opts.runs } else { opts.runs.min(3) };
            match sample(vmm, reference, runs, opts.accel) {
                Ok(s) => metrics.extend(s.metrics("linux", vmm)),
                Err(e) => skipped.push((format!("linux/{}", vmm.id()), e)),
            }
        }
    }
    if let Some(frames) = pt_frames {
        metrics.push(deterministic(
            "memory.kernel_pt_frames",
            "frames",
            frames as f64,
        ));
    }
    measure_cells(opts, &mut metrics, &mut skipped)?;
    measure_runtime(opts, &mut metrics, &mut skipped, &NODE)?;
    measure_runtime(opts, &mut metrics, &mut skipped, &NUMPY)?;
    crate::control::measure(&opts.vmms, opts.accel, &mut metrics, &mut skipped)?;
    crate::profile::measure(opts, &mut metrics, &mut skipped)?;
    crate::workloads::measure(opts, &mut metrics, &mut skipped)?;
    measure_comparisons(opts, &mut metrics, &mut skipped)?;
    Ok(finish(opts, metrics, skipped, mem))
}

/// The results of a measurement, labelled with this machine and its memory
/// latency `mem` measured before the benchmarks.
fn finish(
    opts: &Options,
    metrics: Vec<Metric>,
    skipped: Vec<(String, String)>,
    mem: Option<f64>,
) -> Results {
    let mut r = results(&opts.env, metrics, skipped);
    if let Some(runner) = &mut r.runner {
        runner.mem_latency_ns = mem;
    }
    r
}

/// Pages of the memory probe's buffer (256 MiB).
const PROBE_PAGES: usize = 65_536;

/// The host's memory latency (change `steady-workload-timings`, design
/// D2): nanoseconds per load of dependent loads that visit one cache line
/// of every 4 KiB page of a 256 MiB buffer in a fixed pseudo-random order,
/// the median of five passes of a million loads after one untimed. Every
/// load misses the caches and the TLB, as the large workloads' scattered
/// accesses do; it runs on the host, outside any guest, so no kernel change
/// can move it.
fn mem_latency_ns() -> f64 {
    probe_latency_ns(PROBE_PAGES, 1_000_000, 5)
}

fn probe_latency_ns(pages: usize, loads: usize, passes: usize) -> f64 {
    let (buf, start) = chase_cycle(pages);
    let chase = |n: usize| {
        let mut i = start;
        for _ in 0..n {
            i = buf[i] as usize;
        }
        std::hint::black_box(i)
    };
    chase(loads);
    let mut times: Vec<f64> = (0..passes)
        .map(|_| {
            let t0 = std::time::Instant::now();
            chase(loads);
            t0.elapsed().as_nanos() as f64 / loads as f64
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

/// A buffer of `pages` 4 KiB pages in which one 8-byte word of each page
/// holds the index of the next page's word, the pages in one cycle in a
/// fixed pseudo-random order, each word on a pseudo-random cache line of
/// its page; and the index of the first word.
fn chase_cycle(pages: usize) -> (Vec<u64>, usize) {
    const WORDS: usize = 4096 / 8;
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        // xorshift64: the same order on every run.
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut order: Vec<usize> = (0..pages).collect();
    for i in (1..pages).rev() {
        order.swap(i, (next() % (i as u64 + 1)) as usize);
    }
    let word: Vec<usize> = (0..pages)
        .map(|p| p * WORDS + (next() % 64) as usize * 8)
        .collect();
    let mut buf = vec![0u64; pages * WORDS];
    for k in 0..pages {
        buf[word[order[k]]] = word[order[(k + 1) % pages]] as u64;
    }
    (buf, word[order[0]])
}

/// `metrics` and `skipped` labelled with `environment` and this machine.
pub(crate) fn results(
    environment: &str,
    metrics: Vec<Metric>,
    skipped: Vec<(String, String)>,
) -> Results {
    let cpuinfo = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mut runner = Runner::from_cpuinfo(&cpuinfo);
    runner.kvm = vmm::kvm_available();
    runner.guest_pmu = guest_pmu(&metrics, &skipped);
    runner.tsc_mhz = tsc_mhz(&boot_log());
    Results {
        environment: environment.into(),
        date: today(),
        kvm: runner.kvm,
        metrics,
        skipped,
        runner: Some(runner),
    }
}

/// The same operations with existing mechanisms on this machine (spec
/// `comparisons`): Linux processes, and Firecracker snapshot restore. A
/// comparison that cannot run here is skipped with its reason.
fn measure_comparisons(
    opts: &Options,
    metrics: &mut Vec<Metric>,
    skipped: &mut Vec<(String, String)>,
) -> Result {
    let scratch = crate::compare::scratch_dir();
    std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    match crate::compare::linux_process(&crate::build_cells()?, &scratch) {
        Ok(m) => metrics.extend(m),
        Err(e) => skipped.push(("linux-process".into(), e)),
    }
    if opts.reference {
        match crate::compare::linux_process_in_vm(&crate::build_cells()?, opts.accel, &scratch) {
            Ok(m) => metrics.extend(m),
            Err(e) => skipped.push(("linux-process/firecracker".into(), e)),
        }
        match crate::compare::cpython_in_vm(opts.accel, &scratch, skipped) {
            Ok(m) => metrics.extend(m),
            Err(e) => skipped.push(("cpython/linux-process/firecracker".into(), e)),
        }
        match crate::compare::numpy_in_vm(opts.accel, &scratch) {
            Ok(m) => metrics.extend(m),
            Err(e) => skipped.push(("workload.numpy_*/linux-process/firecracker".into(), e)),
        }
        match crate::compare::node_in_vm(opts.accel, &scratch) {
            Ok(m) => metrics.extend(m),
            Err(e) => skipped.push(("workload.node_cold_us/linux-process/firecracker".into(), e)),
        }
        match crate::compare::firecracker_restore(opts.runs.clamp(3, 20), opts.accel, &scratch) {
            Ok(m) => metrics.extend(m),
            Err(e) => skipped.push(("firecracker-snapshot".into(), e)),
        }
        match crate::compare::criu(opts.runs.clamp(3, 20), &scratch) {
            Ok(m) => metrics.extend(m),
            Err(e) => skipped.push(("criu".into(), e)),
        }
        match crate::compare::gvisor(&crate::build_cells()?, opts.runs.clamp(3, 5), &scratch) {
            Ok(m) => metrics.extend(m),
            Err(e) => skipped.push(("gvisor".into(), e)),
        }
    }
    Ok(())
}

/// Cell metrics: a `bench-cell` kernel spawns and runs the hello cell many
/// times per boot and prints medians; each VMM boots it a few times.
///
/// The VM gets [`CELL_BENCH_MEMORY_MIB`]: forking a 50 MiB cell whose child
/// writes every page needs 100 MiB for cells alone, more than the default
/// 128 MiB VM leaves once the kernel image holds every benchmark program.
fn measure_cells(
    opts: &Options,
    metrics: &mut Vec<Metric>,
    skipped: &mut Vec<(String, String)>,
) -> Result {
    let kernel = build_kernel(Profile::Release, &["bench-cell"])?;
    let guest = Guest::Rhizo(kernel);
    let run_opts = RunOptions {
        stop_at_ready: false,
        timeout: RUN_TIMEOUT,
        limit: None,
        echo: false,
        accel: opts.accel,
        gdb: false,
        network: true,
        pci_card: false,
        cpus: 1,
        pin: false,
        clear_buffers: false,
        memory_mib: CELL_BENCH_MEMORY_MIB,
        bench: None,
        shard: None,
        selfcheck: None,
        control: false,
        broker: None,
        store: None,
        vsock: None,
        leave_free: true,
    };
    let mut pt_frames = None;
    let mut snapshot_bytes = None;
    let mut diff_bytes = None;
    let mut save_diff_bytes = None;
    let mut fork_pt_frames = None;
    let mut large_write_bytes = None;
    let mut density = None;
    // The most cache writes any run counted, or why none counted.
    let (mut api_writes, mut api_skipped) = (None::<u64>, None);
    let (mut kv_shared, mut kv_shared_skipped) = (None::<u64>, None);
    // The most tokens any run prefilled again to restore a loaded session,
    // or why none was restored.
    let (mut prefilled, mut prefill_skipped) = (None::<u64>, None);
    for &vmm in &opts.vmms {
        if let Some(reason) = vmm.unavailable_reason(opts.accel) {
            if opts.cells_only {
                return Err(format!("{} is not available: {reason}", vmm.id()));
            }
            continue; // already reported by the boot benchmark
        }
        report::text(&format!("cells on {}", vmm.id()));
        let (mut spawn, mut run) = (Vec::new(), Vec::new());
        let (mut switch, mut untagged) = (Vec::new(), Vec::new());
        let (mut suspend, mut resume, mut eager, mut touch) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut fork, mut fork_touch, mut template) = (Vec::new(), Vec::new(), Vec::new());
        let (mut export, mut import) = (Vec::new(), Vec::new());
        let (mut suspend_p90, mut suspend_diff) = (Vec::new(), Vec::new());
        let mut after_export = Vec::new();
        let mut save_diff = Vec::new();
        let mut returned = Vec::new();
        let mut busy_backed = Vec::new();
        let (mut cold, mut warm) = (Vec::new(), Vec::new());
        let (mut wasm_cold, mut wasm_warm) = (Vec::new(), Vec::new());
        let (mut file_write_read, mut fork_files) = (Vec::new(), Vec::new());
        let (mut pipe_rtt, mut loopback_rtt, mut tcp_resume) = (Vec::new(), Vec::new(), Vec::new());
        let (mut wire_rtt, mut wire_skipped) = (Vec::new(), None);
        let mut wire_rtt_rules = Vec::new();
        let mut wire_rtt_budget = Vec::new();
        let (mut accel_open, mut accel_token, mut accel_skipped) = (Vec::new(), Vec::new(), None);
        let (mut session_fork, mut kv_restore) = (Vec::new(), Vec::new());
        let (mut channel_rtt, mut handle_pass) = (Vec::new(), Vec::new());
        let mut handle_pass_policed = Vec::new();
        let mut channel_rtt_input = Vec::new();
        let (mut revoke, mut grant) = (Vec::new(), Vec::new());
        let (mut py_cold, mut py_warm) = (Vec::new(), Vec::new());
        let (mut cpy_cold, mut cpy_warm) = (Vec::new(), Vec::new());
        let (mut agent_turn, mut agent_model) = (Vec::new(), Vec::new());
        let (mut agent_suspend_resume, mut agent_fork) = (Vec::new(), Vec::new());
        let mut agent_skipped = None;
        let (mut dyn_run, mut dyn_template) = (Vec::new(), Vec::new());
        let mut save_holds: [Vec<f64>; 3] = Default::default();
        let (mut thread_create, mut futex_wake) = (Vec::new(), Vec::new());
        let (mut raise, mut signal_rtt, mut alarm_late) = (Vec::new(), Vec::new(), Vec::new());
        let mut exec = Vec::new();
        let mut syscall = Vec::new();
        let mut switch_fp = Vec::new();
        let mut same_pointer = Vec::new();
        let (mut switch_domains, mut share_pct) = (Vec::new(), Vec::new());
        let mut switch_1k_domains = Vec::new();
        let (mut switch_same_domain, mut switch_barrier) = (Vec::new(), Vec::new());
        // Host operations on a cell among 4,000 grants (`rhizo-crowd`).
        let mut crowded: [Vec<f64>; 6] = Default::default();
        let mut promote_files = Vec::new();
        let mut viewed: [Vec<f64>; 4] = Default::default();
        let mut child_spawn = Vec::new();
        let (mut image_run, mut image_published) = (Vec::new(), Vec::new());
        let mut fsync_busy = Vec::new();
        let mut volume_speed: [Vec<f64>; 9] = Default::default();
        let mut exposure_check = Vec::new();
        let (mut syscall_kpti, mut switch_kpti, mut run_kpti) =
            (Vec::new(), Vec::new(), Vec::new());
        // The PMU's passes, where the guest has one (spec `profiling`).
        let mut counted = crate::profile::Samples::default();
        let mut pmu = None;
        for _ in 0..opts.runs.clamp(1, 5) {
            let out = vmm::run(vmm, &guest, run_opts)?;
            match parse_cell_line(&out.output) {
                Some(c) if c.spawn_ns == 0 => {
                    skipped.push((
                        format!("cells/{}", vmm.id()),
                        "the kernel cannot convert cycles to time here (no TSC frequency: \
                         no KVM clock, CPUID leaf or PIT)"
                            .into(),
                    ));
                    break;
                }
                Some(c) if out.result != VmResult::Failed => {
                    spawn.push(c.spawn_ns as f64 / 1000.0);
                    run.push(c.run_ns as f64 / 1000.0);
                    switch.push(c.switch_ns as f64);
                    untagged.push(c.switch_untagged_ns as f64);
                    if let Some((c, w)) = parse_workload_line(&out.output) {
                        cold.push(c as f64 / 1000.0);
                        warm.push(w as f64 / 1000.0);
                    }
                    let wasm = |key| crate::profile::field(&out.output, "rhizo-wasm", key);
                    if let (Some(c), Some(w)) = (wasm("cold_ns"), wasm("warm_ns")) {
                        wasm_cold.push(c as f64 / 1000.0);
                        wasm_warm.push(w as f64 / 1000.0);
                    }
                    if let Some(f) = parse_fork_line(&out.output) {
                        fork.push(f.fork_ns as f64 / 1000.0);
                        fork_touch.push(f.fork_touch_ns as f64 / 1000.0);
                        template.push(f.spawn_from_template_ns as f64 / 1000.0);
                        fork_pt_frames = Some(f.fork_pt_frames);
                        large_write_bytes = Some(f.large_write_bytes);
                    }
                    if let Some((c, w)) = parse_python_line(&out.output) {
                        py_cold.push(c as f64 / 1000.0);
                        py_warm.push(w as f64 / 1000.0);
                    }
                    if let Some((c, w)) = parse_cpython_line(&out.output) {
                        cpy_cold.push(c as f64 / 1000.0);
                        cpy_warm.push(w as f64 / 1000.0);
                    }
                    if let Some(held) = parse_save_line(&out.output) {
                        for (values, ns) in save_holds.iter_mut().zip(held) {
                            values.push(ns as f64 / 1000.0);
                        }
                    }
                    match parse_agent_line(&out.output) {
                        Some(Ok([turn, model, suspend_resume, fork])) => {
                            agent_turn.push(turn as f64 / 1000.0);
                            agent_model.push(model as f64 / 1000.0);
                            agent_suspend_resume.push(suspend_resume as f64 / 1000.0);
                            agent_fork.push(fork as f64 / 1000.0);
                        }
                        Some(Err(why)) => agent_skipped = Some(why),
                        None => {}
                    }
                    if let Some((r, t)) = parse_dynamic_line(&out.output) {
                        dyn_run.push(r as f64 / 1000.0);
                        dyn_template.push(t as f64 / 1000.0);
                    }
                    if let Some(bytes) = returned_bytes(&out.output, &out.marks) {
                        returned.push(bytes as f64);
                    }
                    if let Some(bytes) = busy_backed_bytes(&out.marks) {
                        busy_backed.push(bytes as f64);
                    }
                    if let Some(d) = parse_density_line(&out.output) {
                        density = Some(d);
                    }
                    if let Some(ns) = crate::profile::field(&out.output, "rhizo-diff", "suspend_ns")
                    {
                        suspend_diff.push(ns as f64 / 1000.0);
                    }
                    if let Some(bytes) = crate::profile::field(&out.output, "rhizo-diff", "bytes") {
                        diff_bytes = Some(bytes);
                    }
                    if let Some(ns) = crate::profile::field(&out.output, "rhizo-save", "diff_ns") {
                        save_diff.push(ns as f64 / 1000.0);
                    }
                    if let Some(bytes) =
                        crate::profile::field(&out.output, "rhizo-save", "diff_bytes")
                    {
                        save_diff_bytes = Some(bytes);
                    }
                    // How long CPUs spent reporting free blocks (task 2.7 of
                    // `park-idle-cells`): shown, not gated.
                    if let Some(line) = out.output.lines().find(|l| l.starts_with("rhizo-balloon "))
                    {
                        crate::report::text(line);
                    }
                    if let Some((w, f)) = parse_files_line(&out.output) {
                        file_write_read.push(w as f64 / 1000.0);
                        fork_files.push(f as f64 / 1000.0);
                    }
                    if let Some((p, l, r)) = parse_net_line(&out.output) {
                        pipe_rtt.push(p as f64);
                        loopback_rtt.push(l as f64 / 1000.0);
                        tcp_resume.push(r as f64 / 1000.0);
                    }
                    let chan = |key| crate::profile::field(&out.output, "rhizo-chan", key);
                    if let (Some(r), Some(p), Some(v), Some(g)) = (
                        chan("channel_rtt_ns"),
                        chan("handle_pass_ns"),
                        chan("revoke_ns"),
                        chan("grant_ns"),
                    ) {
                        channel_rtt.push(r as f64 / 1000.0);
                        handle_pass.push(p as f64 / 1000.0);
                        revoke.push(v as f64 / 1000.0);
                        grant.push(g as f64 / 1000.0);
                    }
                    if let Some(p) = chan("handle_pass_policed_ns") {
                        handle_pass_policed.push(p as f64 / 1000.0);
                    }
                    if let Some(r) = chan("channel_rtt_input_ns") {
                        channel_rtt_input.push(r as f64 / 1000.0);
                    }
                    match parse_wire_line(&out.output) {
                        Some(Ok((rtt, rules, budget))) => {
                            wire_rtt.push(rtt as f64 / 1000.0);
                            wire_rtt_rules.extend(rules.map(|r| r as f64 / 1000.0));
                            wire_rtt_budget.extend(budget.map(|b| b as f64 / 1000.0));
                        }
                        Some(Err(why)) => wire_skipped = Some(why),
                        None => {}
                    }
                    match parse_accel_line(&out.output) {
                        Some(Ok((open, token))) => {
                            accel_open.push(open as f64 / 1000.0);
                            accel_token.push(token as f64 / 1000.0);
                        }
                        Some(Err(why)) => accel_skipped = Some(why),
                        None => {}
                    }
                    match parse_accel_kv_line(&out.output) {
                        Some(Ok(k)) => {
                            session_fork.push(k.fork_ns as f64 / 1000.0);
                            // Milliseconds per GiB of KV the broker took.
                            if k.kv_bytes > 0 {
                                let gib = k.kv_bytes as f64 / (1u64 << 30) as f64;
                                kv_restore.push(k.restore_ns as f64 / 1e6 / gib);
                            }
                            prefilled = prefilled.max(Some(k.prefilled));
                        }
                        Some(Err(why)) => prefill_skipped = Some(format!("{why} ({})", vmm.id())),
                        None => {}
                    }
                    match parse_api_line(&out.output) {
                        Some(Ok(writes)) => api_writes = api_writes.max(Some(writes)),
                        Some(Err(why)) => api_skipped = Some(format!("{why} ({})", vmm.id())),
                        None => {}
                    }
                    match parse_shared_line(&out.output) {
                        Some(Ok((shared, copies))) => {
                            report::text(&format!(
                                "accel.kv_shared_bytes on {}: {shared} bytes for 10 copies, {copies} unshared",
                                vmm.id()
                            ));
                            kv_shared = kv_shared.max(Some(shared));
                        }
                        Some(Err(why)) => kv_shared_skipped = Some(format!("{why} ({})", vmm.id())),
                        None => {}
                    }
                    if let Some((c, w)) = parse_threads_line(&out.output) {
                        thread_create.push(c as f64 / 1000.0);
                        futex_wake.push(w as f64);
                    }
                    if let Some(k) = parse_kpti_line(&out.output) {
                        syscall_kpti.push(k[0] as f64);
                        switch_kpti.push(k[1] as f64);
                        run_kpti.push(k[2] as f64 / 1000.0);
                    }
                    if let Some(ns) = crate::profile::field(&out.output, "rhizo-ops", "syscall_ns")
                    {
                        syscall.push(ns as f64);
                    }
                    if let Some(ns) = crate::profile::field(&out.output, "rhizo-fp", "switch_fp_ns")
                    {
                        switch_fp.push(ns as f64);
                    }
                    let field = |line, key| crate::profile::field(&out.output, line, key);
                    for (figures, line, key) in [
                        (&mut raise, "rhizo-signal", "raise_ns"),
                        (&mut signal_rtt, "rhizo-signal", "rtt_ns"),
                        (&mut alarm_late, "rhizo-alarm", "late_ns"),
                        (&mut exec, "rhizo-proc", "exec_ns"),
                    ] {
                        figures.extend(field(line, key).map(|ns| ns as f64 / 1000.0));
                    }
                    if let Some(ns) = field("rhizo-shares", "switch_ns") {
                        switch_domains.push(ns as f64);
                    }
                    if let Some(ns) = field("rhizo-shares", "switch_1k_ns") {
                        switch_1k_domains.push(ns as f64);
                    }
                    if let Some(ns) = field("rhizo-barrier", "same_domain_ns") {
                        switch_same_domain.push(ns as f64);
                    }
                    if let Some(ns) = field("rhizo-barrier", "barrier_ns") {
                        switch_barrier.push(ns as f64);
                    }
                    if let Some(ns) = field("rhizo-shares", "same_pointer_ns") {
                        same_pointer.push(ns as f64);
                    }
                    for (v, key) in crowded.iter_mut().zip(CROWD_KEYS) {
                        if let Some(ns) = field("rhizo-crowd", key) {
                            v.push(ns as f64 / 1000.0);
                        }
                    }
                    if let Some(ns) = field("rhizo-promote", "files_ns") {
                        promote_files.push(ns as f64 / 1000.0);
                    }
                    for (v, key) in viewed.iter_mut().zip(VIEW_KEYS) {
                        if let Some(ns) = field("rhizo-view", key) {
                            v.push(ns as f64 / 1000.0);
                        }
                    }
                    if let Some(ns) = field("rhizo-exposure", "check_ns") {
                        exposure_check.push(ns as f64 / 1000.0);
                    }
                    if let Some(ns) = field("rhizo-child", "spawn_ns") {
                        child_spawn.push(ns as f64 / 1000.0);
                    }
                    if let Some(ns) = field("rhizo-image", "run_ns") {
                        image_run.push(ns as f64 / 1000.0);
                    }
                    if let Some(ns) = field("rhizo-image", "published_ns") {
                        image_published.push(ns as f64 / 1000.0);
                    }
                    if let Some(ns) = field("rhizo-volume-busy", "fsync_ns") {
                        fsync_busy.push(ns as f64 / 1000.0);
                    }
                    for (v, (key, figure)) in volume_speed.iter_mut().zip(VOLUME_SPEED) {
                        v.extend(field("rhizo-volume-speed", key).map(|ns| figure(ns as f64)));
                    }
                    if let Some(pct) = field("rhizo-share", "domain_share_pct") {
                        share_pct.push(pct as f64);
                    }
                    for (name, value) in crate::profile::pmu_passes(&out.output) {
                        let unit = if name.ends_with("_insns") {
                            "insns"
                        } else {
                            "cycles"
                        };
                        counted.add(name, unit, value);
                    }
                    pmu = crate::profile::pmu_line(&out.output).map(str::to_string);
                    if let Some(snap) = parse_snapshot_line(&out.output) {
                        suspend.push(snap.suspend_ns as f64 / 1000.0);
                        resume.push(snap.resume_ns as f64 / 1000.0);
                        eager.push(snap.resume_eager_ns as f64 / 1000.0);
                        touch.push(snap.resume_touch_ns as f64 / 1000.0);
                        export.push(snap.export_ns as f64 / 1000.0);
                        import.push(snap.import_ns as f64 / 1000.0);
                        suspend_p90.push(snap.suspend_p90_ns as f64 / 1000.0);
                        after_export.push(snap.suspend_after_export_ns as f64 / 1000.0);
                        snapshot_bytes = Some(snap.bytes);
                    }
                    pt_frames = Some(c.pt_frames);
                }
                _ => {
                    skipped.push((
                        format!("cells/{}", vmm.id()),
                        format!(
                            "no `rhizo-cell` line ({:?}); output:\n{}",
                            out.result, out.output
                        ),
                    ));
                    break;
                }
            }
        }
        let (mut parallel, mut scaling, mut ipi_wake) = (Vec::new(), Vec::new(), Vec::new());
        let (mut thread_scaling, mut shootdown, mut timer_error) =
            (Vec::new(), Vec::new(), Vec::new());
        let mut syscall_scaling = Vec::new();
        let (mut host_op_stall, mut host_op_stall_stopped) = (Vec::new(), Vec::new());
        let (mut parallel_sets, mut due_together) = (Vec::new(), Vec::new());
        let (mut covert, mut covert_sets) = (Vec::new(), Vec::new());
        for _ in 0..opts.runs.clamp(1, 3) {
            let smp = RunOptions {
                cpus: crate::SMP_CPUS,
                ..run_opts
            };
            let out = vmm::run(vmm, &guest, smp)?;
            match parse_smp_line(&out.output) {
                Some(s) if out.result != VmResult::Failed && s.serial_ns > 0 => {
                    let cells = 4.0 * s.cpus as f64;
                    parallel.push(s.parallel_ns as f64 / cells / 1000.0);
                    scaling.push(100.0 * s.parallel_ns as f64 * s.cpus as f64 / s.serial_ns as f64);
                    ipi_wake.push(s.ipi_wake_ns as f64 / 1000.0);
                    if s.threads1_ns > 0 {
                        thread_scaling
                            .push(100.0 * s.threads4_ns as f64 * 4.0 / s.threads1_ns as f64);
                    }
                    shootdown.push(s.shootdown_ns as f64 / 1000.0);
                    timer_error.push(s.timer_error_ns as f64 / 1000.0);
                    host_op_stall.push(s.host_op_stall_ns as f64 / 1000.0);
                    host_op_stall_stopped.push(s.host_op_stall_stopped_ns as f64 / 1000.0);
                    parallel_sets.push(s.parallel_sets_ns as f64 / cells / 1000.0);
                    due_together.push(s.due_together_ns as f64 / 1000.0);
                    if let Some(c) = parse_covert_line(&out.output) {
                        covert.push(c.bps(c.errors));
                        if s.cpus >= 4 {
                            covert_sets.push(c.bps(c.sets_errors));
                        }
                    }
                    if s.syscalls_serial_ns > 0 {
                        syscall_scaling.push(
                            100.0 * s.syscalls_parallel_ns as f64 * s.cpus as f64
                                / s.syscalls_serial_ns as f64,
                        );
                    }
                }
                _ => {
                    skipped.push((
                        format!("cells on {} CPUs/{}", crate::SMP_CPUS, vmm.id()),
                        format!(
                            "no `rhizo-smp` line ({:?}); output:\n{}",
                            out.result, out.output
                        ),
                    ));
                    break;
                }
            }
        }
        let [
            crowd_fork,
            crowd_kill,
            crowd_suspend,
            crowd_resume,
            crowd_end,
            crowd_move,
        ] = &mut crowded;
        let [view_grant, view_read, own_read, view_end] = &mut viewed;
        let mut absent = Vec::new();
        let [save_step, save_beside, save_sum] = &mut save_holds;
        let [
            volume_write,
            volume_scan,
            volume_read,
            volume_fsync,
            volume_load,
            volume_attach,
            volume_grow,
            volume_grow_hold,
            volume_grow_hold_large,
        ] = &mut volume_speed;
        for (name, unit, values) in [
            ("cell.spawn_us", "us", &mut spawn),
            ("cell.run_us", "us", &mut run),
            ("cell.switch_ns", "ns", &mut switch),
            ("cell.switch_untagged_ns", "ns", &mut untagged),
            ("cell.switch_fp_ns", "ns", &mut switch_fp),
            ("cell.switch_domains_ns", "ns", &mut switch_domains),
            ("cell.switch_1k_domains_ns", "ns", &mut switch_1k_domains),
            ("cell.switch_same_domain_ns", "ns", &mut switch_same_domain),
            ("cell.switch_barrier_ns", "ns", &mut switch_barrier),
            ("cell.switch_same_pointer_ns", "ns", &mut same_pointer),
            ("cell.crowded_fork_us", "us", crowd_fork),
            ("cell.crowded_kill_us", "us", crowd_kill),
            ("cell.crowded_suspend_us", "us", crowd_suspend),
            ("cell.crowded_resume_us", "us", crowd_resume),
            ("cell.crowded_end_us", "us", crowd_end),
            ("cell.crowded_move_us", "us", crowd_move),
            ("cell.promote_files_us", "us", &mut promote_files),
            ("sched.domain_share_pct", "%", &mut share_pct),
            ("cell.suspend_us", "us", &mut suspend),
            ("cell.suspend_p90_us", "us", &mut suspend_p90),
            ("breakdown.suspend.after_export_us", "us", &mut after_export),
            ("density.returned_bytes", "bytes", &mut returned),
            ("density.busy_backed_bytes", "bytes", &mut busy_backed),
            ("cell.suspend_diff_us", "us", &mut suspend_diff),
            ("cell.save_diff_us", "us", &mut save_diff),
            ("cell.resume_us", "us", &mut resume),
            ("cell.resume_eager_us", "us", &mut eager),
            ("cell.resume_touch_us", "us", &mut touch),
            ("cell.snapshot_export_us", "us", &mut export),
            ("cell.snapshot_import_us", "us", &mut import),
            ("cell.fork_us", "us", &mut fork),
            ("cell.fork_touch_us", "us", &mut fork_touch),
            ("cell.spawn_from_template_us", "us", &mut template),
            ("workload.cold_us", "us", &mut cold),
            ("workload.warm_us", "us", &mut warm),
            ("workload.wasm_cold_us", "us", &mut wasm_cold),
            ("workload.wasm_warm_us", "us", &mut wasm_warm),
            ("cell.file_write_read_us", "us", &mut file_write_read),
            ("cell.fork_with_files_us", "us", &mut fork_files),
            ("cell.pipe_rtt_ns", "ns", &mut pipe_rtt),
            ("cell.loopback_rtt_us", "us", &mut loopback_rtt),
            ("cell.tcp_resume_us", "us", &mut tcp_resume),
            ("cell.channel_rtt_us", "us", &mut channel_rtt),
            ("cell.handle_pass_us", "us", &mut handle_pass),
            (
                "cell.handle_pass_policed_us",
                "us",
                &mut handle_pass_policed,
            ),
            ("cell.channel_rtt_input_us", "us", &mut channel_rtt_input),
            ("cell.revoke_us", "us", &mut revoke),
            ("cell.grant_us", "us", &mut grant),
            ("cell.view_grant_us", "us", view_grant),
            ("cell.view_read_us", "us", view_read),
            ("cell.view_end_us", "us", view_end),
            ("cell.own_read_us", "us", own_read),
            ("cell.child_spawn_us", "us", &mut child_spawn),
            ("volume.fsync_busy_us", "us", &mut fsync_busy),
            ("volume.write_mib_s", "MiB/s", volume_write),
            ("volume.read_mib_s", "MiB/s", volume_scan),
            ("volume.read_us", "us", volume_read),
            ("volume.fsync_us", "us", volume_fsync),
            ("volume.load_us", "us", volume_load),
            ("volume.attach_ms", "ms", volume_attach),
            ("volume.grow_ms", "ms", volume_grow),
            ("volume.grow_hold_us", "us", volume_grow_hold),
            ("volume.grow_hold_large_us", "us", volume_grow_hold_large),
            ("cell.exposure_check_us", "us", &mut exposure_check),
            ("net.tcp_rtt_us", "us", &mut wire_rtt),
            ("net.tcp_rtt_rules_us", "us", &mut wire_rtt_rules),
            ("net.tcp_rtt_budget_us", "us", &mut wire_rtt_budget),
            ("accel.session_open_us", "us", &mut accel_open),
            ("accel.token_rtt_us", "us", &mut accel_token),
            ("accel.session_fork_us", "us", &mut session_fork),
            ("accel.kv_restore_ms_per_gib", "ms/GiB", &mut kv_restore),
            ("workload.python_cold_us", "us", &mut py_cold),
            ("workload.python_warm_us", "us", &mut py_warm),
            ("workload.cpython_cold_us", "us", &mut cpy_cold),
            ("workload.cpython_warm_us", "us", &mut cpy_warm),
            ("workload.cpython_save_step_us", "us", save_step),
            ("workload.cpython_save_beside_us", "us", save_beside),
            ("workload.cpython_save_sum_us", "us", save_sum),
            ("workload.agent_cpython_turn_us", "us", &mut agent_turn),
            ("workload.agent_cpython_model_us", "us", &mut agent_model),
            (
                "workload.agent_suspend_resume_us",
                "us",
                &mut agent_suspend_resume,
            ),
            ("workload.agent_fork_us", "us", &mut agent_fork),
            ("workload.dynamic_run_us", "us", &mut dyn_run),
            ("workload.dynamic_template_us", "us", &mut dyn_template),
            ("workload.image_run_us", "us", &mut image_run),
            (
                "workload.image_run_published_us",
                "us",
                &mut image_published,
            ),
            ("cell.thread_create_us", "us", &mut thread_create),
            ("cell.futex_wake_ns", "ns", &mut futex_wake),
            ("signal.raise_us", "us", &mut raise),
            ("signal.rtt_us", "us", &mut signal_rtt),
            ("signal.alarm_late_us", "us", &mut alarm_late),
            ("proc.exec_us", "us", &mut exec),
            ("cell.parallel_us", "us", &mut parallel),
            ("cell.parallel_sets_us", "us", &mut parallel_sets),
            ("sched.due_together_us", "us", &mut due_together),
            ("covert.cpu_bps", "bps", &mut covert),
            ("covert.cpu_sets_bps", "bps", &mut covert_sets),
            ("cell.scaling_pct", "%", &mut scaling),
            ("cell.ipi_wake_us", "us", &mut ipi_wake),
            ("cell.thread_scaling_pct", "%", &mut thread_scaling),
            ("cell.shootdown_us", "us", &mut shootdown),
            ("cell.timer_error_us", "us", &mut timer_error),
            ("cell.syscall_ns", "ns", &mut syscall),
            ("cell.syscall_kpti_ns", "ns", &mut syscall_kpti),
            ("cell.switch_kpti_ns", "ns", &mut switch_kpti),
            ("cell.run_kpti_us", "us", &mut run_kpti),
            ("cell.syscall_scaling_pct", "%", &mut syscall_scaling),
            ("cell.host_op_stall_us", "us", &mut host_op_stall),
            (
                "cell.host_op_stall_stopped_us",
                "us",
                &mut host_op_stall_stopped,
            ),
        ] {
            if values.is_empty() {
                absent.push(name);
            }
            if values.is_empty() && name == "net.tcp_rtt_us" {
                let why = match crate::hostnet::for_vmm(vmm, crate::hostnet::Servers::Tests) {
                    crate::hostnet::Network::None(why) => why,
                    _ => wire_skipped
                        .clone()
                        .unwrap_or_else(|| "not measured".into()),
                };
                skipped.push((format!("{name}/{}", vmm.id()), why));
            }
            if values.is_empty() && name == "accel.token_rtt_us" {
                let why = accel_skipped
                    .clone()
                    .unwrap_or_else(|| "not measured".into());
                skipped.push((format!("accel.*/{}", vmm.id()), why));
            }
            if values.is_empty()
                && name == "workload.agent_cpython_turn_us"
                && let Some(why) = &agent_skipped
            {
                skipped.push((format!("workload.agent_*/{}", vmm.id()), why.clone()));
            }
            if !values.is_empty() {
                let boots = if LOWEST_OF_BOOTS.contains(&name) {
                    values.clone()
                } else {
                    Vec::new()
                };
                let (median, p90) = summarize(values);
                metrics.push(Metric {
                    name: name.into(),
                    guest: "rhizo".into(),
                    vmm: Some(vmm.id().into()),
                    unit: unit.into(),
                    median,
                    p90,
                    runs: values.len(),
                    boots,
                });
            }
        }
        if opts.cells_only {
            // Programs built only when their sources are given, as in CI.
            for (source, figures) in [
                ("RHIZO_MICROPYTHON_SRC", ["workload.python_"; 2]),
                (
                    "RHIZO_CPYTHON_SRC",
                    ["workload.cpython_", "workload.agent_"],
                ),
            ] {
                if std::env::var_os(source).is_none() {
                    absent.retain(|name| !figures.iter().any(|f| name.starts_with(f)));
                }
            }
            if !absent.is_empty() {
                let why: Vec<_> = skipped
                    .iter()
                    .map(|(what, e)| format!("{what}: {e}"))
                    .collect();
                return Err(format!(
                    "not measured on {}: {}\n{}",
                    vmm.id(),
                    absent.join(", "),
                    why.join("\n")
                ));
            }
        }
        metrics.extend(counted.metrics(vmm.id()));
        if let Some(pmu) = pmu {
            report::text(&format!("performance counters on {}: {pmu}", vmm.id()));
            if pmu == "none" {
                skipped.push((
                    format!("pmu/{}", vmm.id()),
                    "the guest has no performance counters: no instruction or cycle counts".into(),
                ));
            }
        }
    }
    // The reference of `accel.token_rtt_us` (design D13 of
    // `add-accelerators`): the same broker called directly from the host.
    match crate::hostnet::accel_direct() {
        Ok((open, token)) => {
            for (name, value) in [
                ("accel.session_open_us", open),
                ("accel.token_rtt_us", token),
            ] {
                metrics.push(Metric {
                    name: name.into(),
                    guest: "direct".into(),
                    vmm: Some("host".into()),
                    unit: "us".into(),
                    median: value,
                    p90: value,
                    runs: 1,
                    boots: Vec::new(),
                });
            }
        }
        Err(e) => skipped.push(("accel.*/direct/host".into(), e)),
    }
    // Design D13 of `add-accelerators`: 0 on a broker of the same model.
    match (prefilled, prefill_skipped) {
        (Some(tokens), _) => metrics.push(deterministic(
            "accel.resume_prefill_tokens",
            "tokens",
            tokens as f64,
        )),
        (None, Some(why)) => skipped.push(("accel.resume_prefill_tokens".into(), why)),
        (None, None) => {}
    }
    // Design D13 of `add-accelerators`: 1 on the fake API.
    match (api_writes, api_skipped) {
        (Some(writes), _) => metrics.push(deterministic(
            "accel.api_cache_writes",
            "writes",
            writes as f64,
        )),
        (None, Some(why)) => skipped.push(("accel.api_cache_writes".into(), why)),
        (None, None) => {}
    }
    // Design D13 of `add-accelerators`: one copy's KV for ten.
    match (kv_shared, kv_shared_skipped) {
        (Some(bytes), _) => metrics.push(deterministic(
            "accel.kv_shared_bytes",
            "bytes",
            bytes as f64,
        )),
        (None, Some(why)) => skipped.push(("accel.kv_shared_bytes".into(), why)),
        (None, None) => {}
    }
    if let Some(frames) = pt_frames {
        metrics.push(deterministic("cell.pt_frames", "frames", frames as f64));
    }
    if let Some(bytes) = snapshot_bytes {
        metrics.push(deterministic("cell.snapshot_bytes", "bytes", bytes as f64));
    }
    if let Some(bytes) = diff_bytes {
        metrics.push(deterministic(
            "cell.suspend_diff_bytes",
            "bytes",
            bytes as f64,
        ));
    }
    if let Some(bytes) = save_diff_bytes {
        metrics.push(deterministic("cell.save_diff_bytes", "bytes", bytes as f64));
    }
    if let Some((idle, suspended)) = density {
        metrics.push(deterministic("cell.idle_bytes", "bytes", idle as f64));
        metrics.push(deterministic(
            "cell.suspended_bytes",
            "bytes",
            suspended as f64,
        ));
    }
    if let Some(frames) = fork_pt_frames {
        metrics.push(deterministic(
            "cell.fork_pt_frames",
            "frames",
            frames as f64,
        ));
    }
    if let Some(bytes) = large_write_bytes {
        metrics.push(deterministic(
            "cell.large_write_bytes",
            "bytes",
            bytes as f64,
        ));
    }
    Ok(())
}

/// `(cold_ns, warm_ns)` of the MicroPython line of a `bench-cell` kernel
/// (absent when MicroPython was not built).
fn parse_python_line(output: &str) -> Option<(u64, u64)> {
    let line = output.lines().find(|l| l.starts_with("rhizo-python "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some((field("cold_ns")?, field("warm_ns")?))
}

/// `(cold_ns, warm_ns)` of the CPython line of a `bench-cell` kernel
/// (absent when CPython was not built).
/// A runtime too large for the cell benchmark kernel, measured by a
/// `bench-cell` kernel of its own, the only one embedding its files, in a
/// VM with the memory it needs.
struct Runtime {
    /// The kernel feature that embeds it.
    feature: &'static str,
    /// Its metrics (`workload.<name>_cold_us`, `_warm_us`) and its line
    /// (`rhizo-<name> cold_ns=<median> warm_ns=<median>`, parsed by `parse`).
    name: &'static str,
    parse: fn(&str) -> Option<(u64, u64)>,
    /// Further metrics from the same output, `(metric, unit, value)`;
    /// none when their line is missing.
    extra: fn(&str) -> Vec<(&'static str, &'static str, f64)>,
    /// What it is called in reports.
    title: &'static str,
    /// Why it is not packed, if it is not.
    unavailable: fn() -> Option<String>,
    memory_mib: u32,
}

/// Node.js (change `add-node-workload`).
const NODE: Runtime = Runtime {
    feature: "node",
    name: "node",
    parse: parse_node_line,
    extra: parse_node_jit_line,
    title: "Node.js",
    unavailable: crate::node_unavailable_reason,
    memory_mib: crate::NODE_MEMORY_MIB,
};

/// The packages' CPython computing with numpy (change `add-pip-packages`).
const NUMPY: Runtime = Runtime {
    feature: "packages",
    name: "numpy",
    parse: parse_numpy_line,
    extra: parse_modules_line,
    title: "numpy",
    unavailable: crate::packages_unavailable_reason,
    memory_mib: crate::PACKAGES_MEMORY_MIB,
};

/// The metrics of runtime `rt`: its kernel prints its line; each VMM boots
/// it a few times. Skipped with the reason when it is not packed.
fn measure_runtime(
    opts: &Options,
    metrics: &mut Vec<Metric>,
    skipped: &mut Vec<(String, String)>,
    rt: &Runtime,
) -> Result {
    let all = format!("workload.{}_*", rt.name);
    if let Some(why) = (rt.unavailable)() {
        skipped.push((all, why));
        return Ok(());
    }
    let guest = Guest::Rhizo(build_kernel(Profile::Release, &["bench-cell", rt.feature])?);
    let run_opts = RunOptions {
        stop_at_ready: false,
        timeout: RUN_TIMEOUT,
        limit: None,
        echo: false,
        accel: opts.accel,
        gdb: false,
        network: false,
        pci_card: false,
        cpus: 1,
        pin: false,
        clear_buffers: false,
        memory_mib: rt.memory_mib,
        bench: None,
        shard: None,
        selfcheck: None,
        control: false,
        broker: None,
        store: None,
        vsock: None,
        leave_free: true,
    };
    for &vmm in &opts.vmms {
        if vmm.unavailable_reason(opts.accel).is_some() {
            continue; // already reported by the boot benchmark
        }
        report::text(&format!("{} on {}", rt.title, vmm.id()));
        let (mut cold, mut warm) = (Vec::new(), Vec::new());
        let mut extra: Vec<(&str, &str, Vec<f64>)> = Vec::new();
        for _ in 0..opts.runs.clamp(1, 3) {
            let out = vmm::run(vmm, &guest, run_opts)?;
            match (rt.parse)(&out.output) {
                Some((c, w)) if out.result != VmResult::Failed => {
                    cold.push(c as f64 / 1000.0);
                    warm.push(w as f64 / 1000.0);
                    for (name, unit, value) in (rt.extra)(&out.output) {
                        match extra.iter_mut().find(|e| e.0 == name) {
                            Some(e) => e.2.push(value),
                            None => extra.push((name, unit, vec![value])),
                        }
                    }
                }
                _ => {
                    skipped.push((
                        format!("{all}/{}", vmm.id()),
                        format!(
                            "no `rhizo-{}` line ({:?}); output:\n{}",
                            rt.name, out.result, out.output
                        ),
                    ));
                    break;
                }
            }
        }
        let extra = extra
            .iter_mut()
            .map(|(name, unit, values)| (name.to_string(), *unit, values));
        for (name, unit, values) in [
            (format!("workload.{}_cold_us", rt.name), "us", &mut cold),
            (format!("workload.{}_warm_us", rt.name), "us", &mut warm),
        ]
        .into_iter()
        .chain(extra)
        {
            if !values.is_empty() {
                let (median, p90) = summarize(values);
                metrics.push(Metric {
                    name,
                    guest: "rhizo".into(),
                    vmm: Some(vmm.id().into()),
                    unit: unit.into(),
                    median,
                    p90,
                    runs: values.len(),
                    boots: Vec::new(),
                });
            }
        }
    }
    Ok(())
}

/// `(cold_ns, warm_ns)` of the `rhizo-node` line of a Node.js `bench-cell`
/// kernel.
fn parse_node_line(output: &str) -> Option<(u64, u64)> {
    let line = output.lines().find(|l| l.starts_with("rhizo-node "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some((field("cold_ns")?, field("warm_ns")?))
}

/// The metrics of the `rhizo-node-jit` line of a Node.js `bench-cell`
/// kernel: Node.js with its JIT, cold and warm, and the changes of
/// write-or-execute pages in one cold run (change `node-jit`).
fn parse_node_jit_line(output: &str) -> Vec<(&'static str, &'static str, f64)> {
    let field = |key| crate::profile::field(output, "rhizo-node-jit", key);
    match (field("cold_ns"), field("warm_ns"), field("flips")) {
        (Some(cold), Some(warm), Some(flips)) => vec![
            ("workload.node_jit_cold_us", "us", cold as f64 / 1000.0),
            ("workload.node_jit_warm_us", "us", warm as f64 / 1000.0),
            ("workload.node_jit_flips", "flips", flips as f64),
        ],
        _ => Vec::new(),
    }
}

/// The module metrics the packages' kernel prints after numpy's (task 5.1
/// of `add-cell-modules`, design D8); none when their line is missing.
fn parse_modules_line(output: &str) -> Vec<(&'static str, &'static str, f64)> {
    let field = |key| crate::profile::field(output, "rhizo-modules", key);
    match [
        "add_python_ns",
        "add_numpy_ns",
        "extra_bytes",
        "file_bytes",
        "full_file_bytes",
    ]
    .map(field)
    {
        [
            Some(python),
            Some(numpy),
            Some(extra),
            Some(file),
            Some(full),
        ] => vec![
            ("module.add_us", "us", python as f64 / 1000.0),
            ("module.add_numpy_us", "us", numpy as f64 / 1000.0),
            ("module.extra_bytes", "bytes", extra as f64),
            ("module.file_bytes", "bytes", file as f64),
            ("module.full_file_bytes", "bytes", full as f64),
        ],
        _ => Vec::new(),
    }
}

fn parse_cpython_line(output: &str) -> Option<(u64, u64)> {
    let line = output.lines().find(|l| l.starts_with("rhizo-cpython "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some((field("cold_ns")?, field("warm_ns")?))
}

/// `[step_ns, beside_ns, sum_ns]` of the line on saves of a `bench-cell`
/// kernel (absent when CPython was not built).
fn parse_save_line(output: &str) -> Option<[u64; 3]> {
    let field = |key| crate::profile::field(output, "rhizo-save-steps", key);
    Some([field("step_ns")?, field("beside_ns")?, field("sum_ns")?])
}

/// `[turn_ns, model_ns, suspend_resume_ns, fork_ns]` of the CPython agent's line of
/// a `bench-cell` kernel, or why the kernel skipped it.
fn parse_agent_line(output: &str) -> Option<Result<[u64; 4]>> {
    let line = output
        .lines()
        .find_map(|l| l.strip_prefix("rhizo-agent "))?;
    if let Some(why) = line.strip_prefix("skipped: ") {
        return Some(Err(why.to_string()));
    }
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    let figures = [
        field("turn_ns")?,
        field("model_ns")?,
        field("suspend_resume_ns")?,
        field("fork_ns")?,
    ];
    Some(Ok(figures))
}

/// `(run_ns, template_ns)` of the dynamic linking line of a `bench-cell`
/// kernel (absent when the dynamic programs were not packed).
fn parse_dynamic_line(output: &str) -> Option<(u64, u64)> {
    let line = output.lines().find(|l| l.starts_with("rhizo-dynamic "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some((field("run_ns")?, field("template_ns")?))
}

/// `(cold_ns, warm_ns)` of the numpy line of a `bench-cell` kernel (absent
/// when the packages were not packed).
fn parse_numpy_line(output: &str) -> Option<(u64, u64)> {
    let field = |key| crate::profile::field(output, "rhizo-numpy", key);
    Some((field("cold_ns")?, field("warm_ns")?))
}

/// Memory given back to the host (design D8 of `park-idle-cells`): the
/// drop in the VMM's proportional set size from the `returned-live` mark,
/// 1000 forks live, to `returned-after`, once they ended and their blocks
/// were reported; shown beside what the forks took in the VM. `None` when
/// the kernel printed no `rhizo-returned` line (no balloon device).
fn returned_bytes(output: &str, marks: &[crate::vmm::Mark]) -> Option<u64> {
    let touched = crate::profile::field(output, "rhizo-returned", "touched_bytes")?;
    let pss = |name: &str| marks.iter().find(|m| m.name == name)?.pss_bytes;
    let drop = pss("returned-live")?.saturating_sub(pss("returned-after")?);
    report::text(&returned_note(drop, touched));
    // Where the rest is (design D2 of `report-what-stays-free`): shown.
    if let Some(line) = output.lines().find(|l| l.starts_with("rhizo-returned ")) {
        report::text(line);
    }
    Some(drop)
}

/// Memory a busy VM keeps backed after a burst (design D3 of
/// `report-what-stays-free`): the VMM's proportional set size at the
/// `busy-after` mark, 1000 forks ended 10 s before while a cell kept
/// working, less at `busy-before`, before the forks. `None` without both
/// marks (no balloon device).
fn busy_backed_bytes(marks: &[crate::vmm::Mark]) -> Option<i64> {
    let pss = |name: &str| marks.iter().find(|m| m.name == name)?.pss_bytes;
    Some(pss("busy-after")? as i64 - pss("busy-before")? as i64)
}

/// The line beside `density.returned_bytes`: a drop above what the forks
/// took counts memory they never held, and says so.
fn returned_note(drop: u64, touched: u64) -> String {
    let note = format!(
        "returned to the host: {} KiB of the {} KiB the forks took",
        drop / 1024,
        touched / 1024
    );
    match drop > touched {
        true => format!("{note} (more than they took: other memory counted)"),
        false => note,
    }
}

/// `(idle_bytes, suspended_bytes)` of the density line of a `bench-cell`
/// kernel.
fn parse_density_line(output: &str) -> Option<(u64, u64)> {
    let line = output.lines().find(|l| l.starts_with("rhizo-density "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some((field("idle_bytes")?, field("suspended_bytes")?))
}

/// The network card line of a `bench-cell` kernel: the round trip to the
/// host's echo server in nanoseconds with egress `full`, and with a policy
/// of 16 rules when given (`tcp_rtt_rules_ns`), and with a network budget
/// that never binds when given (`tcp_rtt_budget_ns`), or why it was not
/// measured.
fn parse_wire_line(output: &str) -> Option<std::result::Result<Wire, String>> {
    let line = output.lines().find(|l| l.starts_with("rhizo-wire "))?;
    if let Some(why) = line.strip_prefix("rhizo-wire skipped: ") {
        return Some(Err(why.trim().to_string()));
    }
    let rtt = crate::profile::field(line, "rhizo-wire", "tcp_rtt_ns")?;
    let rules = crate::profile::field(line, "rhizo-wire", "tcp_rtt_rules_ns");
    let budget = crate::profile::field(line, "rhizo-wire", "tcp_rtt_budget_ns");
    Some(Ok((rtt, rules, budget)))
}

/// The round trips of [`parse_wire_line`]: without rules, with them, with
/// a budget.
type Wire = (u64, Option<u64>, Option<u64>);

/// `(session_open_ns, token_rtt_ns)` of the accelerator line of a
/// `bench-cell` kernel, or why it was skipped (no broker on that VMM).
fn parse_accel_line(output: &str) -> Option<std::result::Result<(u64, u64), String>> {
    let line = output.lines().find(|l| l.starts_with("rhizo-accel "))?;
    if let Some(why) = line.strip_prefix("rhizo-accel skipped: ") {
        return Some(Err(why.trim().to_string()));
    }
    let open = crate::profile::field(line, "rhizo-accel", "session_open_ns")?;
    let token = crate::profile::field(line, "rhizo-accel", "token_rtt_ns")?;
    Some(Ok((open, token)))
}

/// The figures of a session of 8,192 tokens forked, saved and loaded, as
/// a `bench-cell` kernel prints them.
#[derive(Debug, PartialEq)]
struct AccelKv {
    fork_ns: u64,
    prefilled: u64,
    restore_ns: u64,
    kv_bytes: u64,
}

/// The line of a `bench-cell` kernel's long session, or why it was skipped
/// (no broker on that VMM).
fn parse_accel_kv_line(output: &str) -> Option<std::result::Result<AccelKv, String>> {
    let line = output.lines().find(|l| l.starts_with("rhizo-accel-kv "))?;
    if let Some(why) = line.strip_prefix("rhizo-accel-kv skipped: ") {
        return Some(Err(why.trim().to_string()));
    }
    let field = |key| crate::profile::field(line, "rhizo-accel-kv", key);
    Some(Ok(AccelKv {
        fork_ns: field("fork_ns")?,
        prefilled: field("prefilled")?,
        restore_ns: field("restore_ns")?,
        kv_bytes: field("kv_bytes")?,
    }))
}

/// The provider cache writes of the hosted-model line of a `bench-cell`
/// kernel, or why it was skipped (no broker on that VMM).
fn parse_api_line(output: &str) -> Option<std::result::Result<u64, String>> {
    let line = output.lines().find(|l| l.starts_with("rhizo-accel-api "))?;
    if let Some(why) = line.strip_prefix("rhizo-accel-api skipped: ") {
        return Some(Err(why.trim().to_string()));
    }
    crate::profile::field(line, "rhizo-accel-api", "cache_writes").map(Ok)
}

/// `(kv_shared_bytes, copies_bytes)` of the line of a `bench-cell`
/// kernel's ten suspended forks of one session, or why it was skipped (no
/// broker on that VMM).
fn parse_shared_line(output: &str) -> Option<std::result::Result<(u64, u64), String>> {
    let line = output
        .lines()
        .find(|l| l.starts_with("rhizo-accel-shared "))?;
    if let Some(why) = line.strip_prefix("rhizo-accel-shared skipped: ") {
        return Some(Err(why.trim().to_string()));
    }
    let field = |key| crate::profile::field(line, "rhizo-accel-shared", key);
    Some(Ok((field("kv_shared_bytes")?, field("copies_bytes")?)))
}

/// `(pipe_rtt_ns, loopback_rtt_ns, tcp_resume_ns)` of the network line of
/// a `bench-cell` kernel.
fn parse_net_line(output: &str) -> Option<(u64, u64, u64)> {
    let line = output.lines().find(|l| l.starts_with("rhizo-net "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some((
        field("pipe_rtt_ns")?,
        field("loopback_rtt_ns")?,
        field("tcp_resume_ns")?,
    ))
}

/// The multi-core line of a `bench-cell` kernel booted with several CPUs.
#[derive(Debug, PartialEq, Eq)]
struct SmpLine {
    cpus: u64,
    serial_ns: u64,
    parallel_ns: u64,
    ipi_wake_ns: u64,
    /// `parsum` with 1 and with 4 threads, and one `munmap` while the
    /// cell's other threads run (design D9 of `add-parallel-threads`).
    threads1_ns: u64,
    threads4_ns: u64,
    shootdown_ns: u64,
    /// The worst secondary CPU's distance from 10 ms of a 10 ms timed wait
    /// (change `fix-secondary-cpu-timer`).
    timer_error_ns: u64,
    /// 4 `piper` cells per CPU making system calls, one CPU after the other
    /// and on every CPU (design D3 of `split-sockets-lock`).
    syscalls_serial_ns: u64,
    syscalls_parallel_ns: u64,
    /// The median longest stall of a running cell while the host operates
    /// on another from the run's stop condition, and between runs (design
    /// D6 of `host-ops-per-cell`).
    host_op_stall_ns: u64,
    host_op_stall_stopped_ns: u64,
    /// The `spin` batch with exclusive CPU sets (design D17 of
    /// `add-cell-hierarchy`).
    parallel_sets_ns: u64,
    /// Four cells due at one moment, 2 ms of work each, until the last is
    /// done (change `wake-idle-cpus`).
    due_together_ns: u64,
}

/// The CPU-contention channel between two domains of a `bench-cell`
/// kernel booted with several CPUs (design D12 of `add-cell-hierarchy`):
/// bits of `period_ns` each, and the receiver's errors on a shared CPU and
/// with an exclusive set each.
#[derive(Debug, PartialEq, Eq)]
struct CovertLine {
    period_ns: u64,
    bits: u64,
    errors: u64,
    sets_errors: u64,
}

impl CovertLine {
    /// The channel's capacity in bits per second with `errors` wrong bits:
    /// a binary symmetric channel's, `1 - H(p)` bits per period.
    fn bps(&self, errors: u64) -> f64 {
        let p = errors as f64 / self.bits.max(1) as f64;
        let h = |x: f64| if x <= 0.0 { 0.0 } else { -x * x.log2() };
        (1.0 - h(p) - h(1.0 - p)) * 1e9 / self.period_ns.max(1) as f64
    }
}

fn parse_covert_line(output: &str) -> Option<CovertLine> {
    let field = |key| crate::profile::field(output, "rhizo-covert", key);
    Some(CovertLine {
        period_ns: field("period_ns")?,
        bits: field("bits")?,
        errors: field("errors")?,
        sets_errors: field("sets_errors")?,
    })
}

fn parse_smp_line(output: &str) -> Option<SmpLine> {
    let line = output.lines().find(|l| l.starts_with("rhizo-smp "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some(SmpLine {
        cpus: field("cpus")?,
        serial_ns: field("serial_ns")?,
        parallel_ns: field("parallel_ns")?,
        ipi_wake_ns: field("ipi_wake_ns")?,
        threads1_ns: field("threads1_ns")?,
        threads4_ns: field("threads4_ns")?,
        shootdown_ns: field("shootdown_ns")?,
        timer_error_ns: field("timer_error_ns")?,
        syscalls_serial_ns: field("syscalls_serial_ns")?,
        syscalls_parallel_ns: field("syscalls_parallel_ns")?,
        host_op_stall_ns: field("host_op_stall_ns")?,
        host_op_stall_stopped_ns: field("host_op_stall_stopped_ns")?,
        parallel_sets_ns: field("parallel_sets_ns")?,
        due_together_ns: field("due_together_ns")?,
    })
}

/// `[syscall_kpti_ns, switch_kpti_ns, run_kpti_ns]` of the KPTI
/// line of a `bench-cell` kernel (design D5 of `add-kpti`).
fn parse_kpti_line(output: &str) -> Option<[u64; 3]> {
    let line = output.lines().find(|l| l.starts_with("rhizo-kpti "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some([
        field("syscall_kpti_ns")?,
        field("switch_kpti_ns")?,
        field("run_kpti_ns")?,
    ])
}

/// `(create_ns, futex_wake_ns)` of the threads line of a `bench-cell`
/// kernel.
fn parse_threads_line(output: &str) -> Option<(u64, u64)> {
    let line = output.lines().find(|l| l.starts_with("rhizo-threads "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some((field("create_ns")?, field("futex_wake_ns")?))
}

/// `(write_read_ns, fork_ns)` of the files line of a `bench-cell` kernel.
fn parse_files_line(output: &str) -> Option<(u64, u64)> {
    let line = output.lines().find(|l| l.starts_with("rhizo-files "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some((field("write_read_ns")?, field("fork_ns")?))
}

/// `(cold_ns, warm_ns)` of the real-workload line of a `bench-cell` kernel.
fn parse_workload_line(output: &str) -> Option<(u64, u64)> {
    let line = output.lines().find(|l| l.starts_with("rhizo-workload "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some((field("cold_ns")?, field("warm_ns")?))
}

/// Fork and template figures printed by a `bench-cell` kernel.
#[derive(Debug, PartialEq, Eq)]
struct ForkLine {
    fork_ns: u64,
    fork_touch_ns: u64,
    fork_pt_frames: u64,
    spawn_from_template_ns: u64,
    large_write_bytes: u64,
}

fn parse_fork_line(output: &str) -> Option<ForkLine> {
    let line = output.lines().find(|l| l.starts_with("rhizo-fork "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some(ForkLine {
        fork_ns: field("fork_ns")?,
        fork_touch_ns: field("fork_touch_ns")?,
        fork_pt_frames: field("fork_pt_frames")?,
        spawn_from_template_ns: field("spawn_from_template_ns")?,
        large_write_bytes: field("large_write_bytes")?,
    })
}

/// Suspend/resume figures printed by a `bench-cell` kernel.
#[derive(Debug, PartialEq, Eq)]
struct SnapshotLine {
    suspend_ns: u64,
    resume_ns: u64,
    resume_eager_ns: u64,
    resume_touch_ns: u64,
    bytes: u64,
    export_ns: u64,
    import_ns: u64,
    suspend_p90_ns: u64,
    suspend_after_export_ns: u64,
}

fn parse_snapshot_line(output: &str) -> Option<SnapshotLine> {
    let line = output.lines().find(|l| l.starts_with("rhizo-snapshot "))?;
    let field = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some(SnapshotLine {
        suspend_ns: field("suspend_ns")?,
        resume_ns: field("resume_ns")?,
        resume_eager_ns: field("resume_eager_ns")?,
        resume_touch_ns: field("resume_touch_ns")?,
        bytes: field("bytes")?,
        export_ns: field("export_ns")?,
        import_ns: field("import_ns")?,
        suspend_p90_ns: field("suspend_p90_ns")?,
        suspend_after_export_ns: field("suspend_after_export_ns")?,
    })
}

/// Figures printed by a `bench-cell` kernel.
#[derive(Debug, PartialEq, Eq)]
struct CellLine {
    spawn_ns: u64,
    run_ns: u64,
    pt_frames: u64,
    switch_ns: u64,
    switch_untagged_ns: u64,
}

fn parse_cell_line(output: &str) -> Option<CellLine> {
    let line = output.lines().find(|l| l.starts_with("rhizo-cell "))?;
    let field = |key: &str| {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    Some(CellLine {
        spawn_ns: field("spawn_ns")?,
        run_ns: field("run_ns")?,
        pt_frames: field("pt_frames")?,
        switch_ns: field("switch_ns")?,
        switch_untagged_ns: field("switch_untagged_ns")?,
    })
}

pub(crate) fn deterministic(name: &str, unit: &str, value: f64) -> Metric {
    Metric {
        name: name.into(),
        guest: "rhizo".into(),
        vmm: None,
        unit: unit.into(),
        median: value,
        p90: value,
        runs: 1,
        boots: Vec::new(),
    }
}

struct Samples {
    ready_ms: Vec<f64>,
    cycles: Vec<f64>,
    pt_frames: Option<u64>,
}

impl Samples {
    fn metrics(mut self, guest: &str, vmm: Vmm) -> Vec<Metric> {
        let mut out = Vec::new();
        let mut push = |name: &str, unit: &str, values: &mut Vec<f64>| {
            if !values.is_empty() {
                let (median, p90) = summarize(values);
                out.push(Metric {
                    name: name.into(),
                    guest: guest.into(),
                    vmm: Some(vmm.id().into()),
                    unit: unit.into(),
                    median,
                    p90,
                    runs: values.len(),
                    boots: Vec::new(),
                });
            }
        };
        push("boot.time_to_ready_ms", "ms", &mut self.ready_ms);
        push("boot.kernel_cycles", "cycles", &mut self.cycles);
        out
    }
}

/// Boots `guest` `runs` times (after one discarded warm-up run).
fn sample(vmm: Vmm, guest: &Guest, runs: usize, accel: Accel) -> Result<Samples> {
    let name = match guest {
        Guest::Rhizo(_) => "rhizo",
        Guest::ReferenceLinux { .. } => "linux",
    };
    report::text(&format!("{name} on {}: {runs} boots", vmm.id()));
    let opts = RunOptions {
        stop_at_ready: true,
        timeout: RUN_TIMEOUT,
        limit: None,
        echo: false,
        accel,
        gdb: false,
        network: false,
        pci_card: false,
        cpus: 1,
        pin: false,
        clear_buffers: false,
        memory_mib: vmm::DEFAULT_MEMORY_MIB,
        bench: None,
        shard: None,
        selfcheck: None,
        control: false,
        broker: None,
        store: None,
        vsock: None,
        leave_free: true,
    };
    let mut samples = Samples {
        ready_ms: Vec::new(),
        cycles: Vec::new(),
        pt_frames: None,
    };
    for i in 0..=runs {
        let run = vmm::run(vmm, guest, opts)?;
        let Some(ready) = run.time_to_ready else {
            return Err(format!(
                "{name} on {} never printed the ready marker ({:?}); output:\n{}",
                vmm.id(),
                run.result,
                run.output
            ));
        };
        if run.result == VmResult::Failed {
            return Err(format!("{name} on {} failed:\n{}", vmm.id(), run.output));
        }
        if i == 0 {
            samples.pt_frames = parse_pt_frames(&run.output);
            continue; // warm-up: page cache, binary loading
        }
        samples.ready_ms.push(ready.as_secs_f64() * 1000.0);
        if let Some(c) = run.ready_cycles {
            samples.cycles.push(c as f64);
        }
    }
    Ok(samples)
}

fn parse_pt_frames(output: &str) -> Option<u64> {
    let line = output.lines().find(|l| l.starts_with("memory:"))?;
    let before = line.split(" page-table frames").next()?;
    before.rsplit(' ').next()?.parse().ok()
}

fn today() -> String {
    Command::new("date")
        .args(["-u", "+%Y-%m-%d"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into())
}

fn print_table(results: &Results) {
    report::data("bench-results", &results.to_json());
    report::text(&format!(
        "\nbenchmark results (environment `{}`, {}, KVM: {})",
        results.environment,
        results.date,
        if results.kvm { "yes" } else { "no" }
    ));
    report::text(&format!(
        "{:<44} {:>14} {:>14} {:>5}",
        "metric", "median", "p90", "runs"
    ));
    for m in &results.metrics {
        report::text(&format!(
            "{:<44} {:>14} {:>14} {:>5}",
            m.key(),
            format!("{:.3} {}", m.median, m.unit),
            format!("{:.3}", m.p90),
            m.runs
        ));
    }
    for (vmm, reason) in &results.skipped {
        report::text(&format!("skipped {vmm}: {reason}"));
    }
    if let Some(r) = &results.runner {
        let yes_no = |b: Option<bool>| match b {
            Some(true) => "yes",
            Some(false) => "no",
            None => "unknown",
        };
        report::text(&format!(
            "runner: class `{}` ({}; family {} model {} stepping {} microcode {}; {} CPUs; KVM: \
             {}; guest PMU: {}; TSC: {}; memory latency: {})",
            r.class(),
            r.model_name,
            r.cpu_family,
            r.model,
            r.stepping,
            r.microcode,
            r.cores,
            yes_no(Some(r.kvm)),
            yes_no(r.guest_pmu),
            r.tsc_mhz
                .map_or("unknown".to_string(), |mhz| format!("{mhz:.3} MHz")),
            r.mem_latency_ns
                .map_or("unknown".to_string(), |ns| format!("{ns:.1} ns")),
        ));
    }
}

// ---------------------------------------------------------------------------
// Baseline
// ---------------------------------------------------------------------------

fn baseline_path() -> PathBuf {
    workspace_root().join(BASELINE)
}

fn load_baseline() -> Result<Value> {
    let path = baseline_path();
    let text =
        fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{} is not valid JSON: {e}", path.display()))
}

/// Whether `metric` is gated in `env`. Metrics listed under `ungated.<env>`
/// are recorded but never fail the gate (for example, TSC cycles on shared CI
/// runners, whose hosts run at different TSC frequencies); an entry ending
/// in `.` covers every metric it starts (`breakdown.`).
fn is_gated(baseline: &Value, env: &str, metric: &str) -> bool {
    if REPORTED_ONLY.iter().any(|p| metric.starts_with(p)) {
        return false;
    }
    !baseline["ungated"][env].as_array().is_some_and(|names| {
        names
            .iter()
            .filter_map(Value::as_str)
            .any(|n| n == metric || (n.ends_with('.') && metric.starts_with(n)))
    })
}

/// The fields of the `rhizo-crowd` line: fork, kill, suspend and resume of
/// a cell among 4,000 grants (change `index-grants-per-cell`), the end of
/// a cell holding a channel end and a move in the tree among them (change
/// `grant-gone-index`).
const CROWD_KEYS: [&str; 6] = [
    "fork_ns",
    "kill_ns",
    "suspend_ns",
    "resume_ns",
    "end_ns",
    "move_ns",
];

/// The fields of the `rhizo-view` line: a snapshot view granted, and 1 MiB
/// read through a live view and from a cell's own files (task 3.5 of
/// `add-cell-hierarchy`); the grant of a view's owner with forks revoked
/// (change `keep-owned-copies`).
const VIEW_KEYS: [&str; 4] = ["grant_ns", "read_ns", "own_read_ns", "end_ns"];

type Figure = fn(f64) -> f64;

/// The figures of the `rhizo-volume-speed` line, in the order of their
/// metrics, and what makes the metric of the nanoseconds. The cell moves 64
/// MiB in whole pieces of 100 KiB, 655 of them.
const VOLUME_SPEED: [(&str, Figure); 9] = [
    ("write_ns", mib_s),
    ("scan_ns", mib_s),
    ("read_ns", |ns| ns / 1e3),
    ("fsync_ns", |ns| ns / 1e3),
    ("load_ns", |ns| ns / 1e3),
    ("attach_ns", |ns| ns / 1e6),
    ("grow_ns", |ns| ns / 1e6),
    ("grow_hold_ns", |ns| ns / 1e3),
    ("grow_hold_large_ns", |ns| ns / 1e3),
];

fn mib_s(ns: f64) -> f64 {
    655.0 * 100.0 / 1024.0 / (ns / 1e9)
}

/// Memory of the cell benchmark VM, in MiB.
pub(crate) const CELL_BENCH_MEMORY_MIB: u32 = 256;

/// Allowed regression, in percent, for `m` in `env`: instructions counted
/// under QEMU's `-icount` are exact, so their threshold is narrow (spec
/// `profiling`).
fn threshold_pct(baseline: &Value, env: &str, m: &Metric) -> f64 {
    let t = &baseline["thresholds_pct"];
    if DETERMINISTIC.contains(&m.name.as_str()) {
        t["deterministic"].as_f64().unwrap_or(1.0)
    } else if m.vmm.as_deref().is_some_and(|v| v.ends_with("-icount")) {
        t["instructions"].as_f64().unwrap_or(2.0)
    } else {
        timing_threshold_pct(baseline, env)
    }
}

/// The timing threshold of `env`, in percent.
fn timing_threshold_pct(baseline: &Value, env: &str) -> f64 {
    baseline["thresholds_pct"]["timing"][env]
        .as_f64()
        .unwrap_or(50.0)
}

/// Whether the metric stored under `key` (`name/guest/vmm`) is a timing
/// one: neither deterministic nor an instruction count under `-icount`.
/// Only timings depend on the runner's class.
fn is_timing_key(key: &str) -> bool {
    let mut parts = key.split('/');
    let name = parts.next().unwrap_or_default();
    let vmm = parts.nth(1);
    vmm.is_some_and(|v| !v.ends_with("-icount")) && !DETERMINISTIC.contains(&name)
}

/// What a run's timings are compared with (change `bench-runner-class`).
#[derive(Debug, PartialEq)]
pub enum Comparison {
    /// The baselines of its runner class, `classes.<env>.<class>`.
    Class(String),
    /// None: the environment has classes and the run's has none (the
    /// model, or why it is not known); timings are checked only against
    /// a wide multiple of the slowest known class (changes
    /// `bench-class-gates`, `gate-unknown-classes`).
    Unknown(String),
    /// The default baselines: the environment holds no runner classes.
    Default,
}

impl Comparison {
    /// The run's class against the classes stored for `env`.
    pub fn of(baseline: &Value, env: &str, results: &Results) -> Self {
        match &results.runner {
            _ if !baseline["classes"][env].is_object() => Self::Default,
            Some(r) if baseline["classes"][env][r.class()].is_object() => Self::Class(r.class()),
            Some(r) if !r.model_name.is_empty() => Self::Unknown(r.model_name.clone()),
            _ => Self::Unknown("not recorded".into()),
        }
    }

    /// The line the gate prints.
    pub fn note(&self) -> String {
        match self {
            Self::Class(class) => {
                format!("runner class `{class}`: timings compared against its own baselines")
            }
            Self::Unknown(model) => {
                format!(
                    "unknown runner class: {model}; timings checked against \
                     {UNKNOWN_CLASS_FACTOR} times the slowest known class"
                )
            }
            Self::Default => {
                "no runner classes in this environment: timings compared against its default".into()
            }
        }
    }
}

/// The values a run is compared with: the default `environments.<env>`,
/// where the run's class ([`Comparison`]) stores a timing in
/// `classes.<env>.<class>`, that value instead. Deterministic figures and
/// instruction counts are always the default's.
pub fn stored_values(baseline: &Value, env: &str, results: &Results) -> Map<String, Value> {
    let mut values = baseline["environments"][env]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Comparison::Class(class) = Comparison::of(baseline, env, results)
        && let Some(own) = baseline["classes"][env][&class].as_object()
    {
        for (key, value) in own {
            if is_timing_key(key) && values.contains_key(key) {
                values.insert(key.clone(), value.clone());
            }
        }
    }
    values
}

/// Entries of `classes.<env>` that are not allowed: a class only re-values
/// timings the default baseline has, so it can neither loosen a
/// deterministic or `-icount` gate nor add a metric of its own.
pub fn invalid_class_entries(baseline: &Value, env: &str) -> Vec<String> {
    let default = &baseline["environments"][env];
    let Some(classes) = baseline["classes"][env].as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (class, values) in classes {
        let Some(values) = values.as_object() else {
            out.push(format!("{class}: not an object"));
            continue;
        };
        for (key, value) in values {
            if !is_timing_key(key) {
                out.push(format!("{class}: {key} is not a timing"));
            } else if default[key].as_f64().is_none() {
                out.push(format!("{class}: {key} has no default baseline"));
            } else if value.as_f64().is_none() {
                out.push(format!("{class}: {key} is not a number"));
            }
        }
    }
    let wide = timing_threshold_pct(baseline, env);
    for (class, gates) in baseline["class_gates"][env]
        .as_object()
        .into_iter()
        .flatten()
    {
        let values = &classes.get(class).cloned().unwrap_or_default();
        for (name, pct) in gates.as_object().into_iter().flatten() {
            let timed = values
                .as_object()
                .is_some_and(|v| v.keys().any(|k| k.split('/').next() == Some(name.as_str())));
            match pct.as_f64() {
                _ if !timed => out.push(format!("{class}: gate {name} has no timing of the class")),
                Some(p) if p > 0.0 && p < wide => {}
                _ => out.push(format!(
                    "{class}: gate {name} is not a percentage below {wide}"
                )),
            }
        }
    }
    out
}

/// Runs on one class from which its baselines are learned, at least.
pub const LEARN_RUNS: usize = 5;

/// The narrowest gate of a metric on a class, in percent.
const CLASS_GATE_MIN_PCT: f64 = 5.0;

/// How a metric of a known class fared against its class's gate
/// (`class_gates.<env>.<class>.<name>`, change `bench-class-gates`): the
/// geometric mean, over the VMMs that measured it, of the run's value
/// against the class's, worse when above 1.
#[derive(Debug, PartialEq)]
pub struct GroupRegression {
    pub name: String,
    pub class: String,
    pub worse_pct: f64,
    pub allowed_pct: f64,
}

/// The geometric mean of how much worse each of `name`'s values in
/// `values` is than in `against` (1 = the same); `None` if they share none.
fn group_ratio(
    name: &str,
    values: &Map<String, Value>,
    against: &Map<String, Value>,
) -> Option<f64> {
    let logs: Vec<f64> = values
        .iter()
        .filter(|(k, _)| k.split('/').next() == Some(name) && is_timing_key(k))
        .filter_map(|(k, v)| Some((v.as_f64()?, against.get(k)?.as_f64()?)))
        .filter(|&(v, a)| v > 0.0 && a > 0.0)
        .map(|(v, a)| {
            let r = if HIGHER_IS_BETTER.contains(&name) {
                a / v
            } else {
                v / a
            };
            r.ln()
        })
        .collect();
    (!logs.is_empty()).then(|| (logs.iter().sum::<f64>() / logs.len() as f64).exp())
}

/// The run's timings as a baseline-shaped map (`name/guest/vmm` to value).
fn timing_values(results: &Results) -> Map<String, Value> {
    results
        .metrics
        .iter()
        .filter(|m| m.guest == "rhizo" && is_timing_key(&m.key()))
        .map(|m| (m.key(), json!(m.gated())))
        .collect()
}

/// The metrics of a run on a known class that are worse than their class
/// gate allows, over the VMMs together: a regression of an operation shows
/// on every VMM at once, and their mean is steadier than any one of them.
pub fn group_regressions(baseline: &Value, env: &str, results: &Results) -> Vec<GroupRegression> {
    let Comparison::Class(class) = Comparison::of(baseline, env, results) else {
        return Vec::new();
    };
    let (Some(gates), Some(own)) = (
        baseline["class_gates"][env][&class].as_object(),
        baseline["classes"][env][&class].as_object(),
    ) else {
        return Vec::new();
    };
    let values = timing_values(results);
    gates
        .iter()
        .filter(|(name, _)| is_gated(baseline, env, name))
        .filter_map(|(name, pct)| {
            let allowed_pct = pct.as_f64()?;
            let worse_pct = (group_ratio(name, &values, own)? - 1.0) * 100.0;
            (worse_pct > allowed_pct).then(|| GroupRegression {
                name: name.clone(),
                class: class.clone(),
                worse_pct,
                allowed_pct,
            })
        })
        .collect()
}

/// How many times the slowest known class a run on an unknown class may
/// take, over the VMMs together, before the gate fails (change
/// `gate-unknown-classes`): wide enough for a class's own speed (at most
/// 1.63 over 48 runs on main), narrow enough for the suspend regression
/// of December 2026 (6.3 to 12.9 on every unknown class).
pub const UNKNOWN_CLASS_FACTOR: f64 = 3.0;

/// How many times the slowest known class one timing of a run on an
/// unknown class may take on its own VMM (change `unknown-key-factor`):
/// a fault of one VMM hides in the mean over the VMMs (Firecracker's
/// `cell.snapshot_export_us`, 12 to 18 times its value in December
/// 2026), while no single key of 48 runs on main before it read more
/// than 3.53.
pub const UNKNOWN_KEY_FACTOR: f64 = 6.0;

/// The slowest value any known class has for each gated timing of `env`:
/// the default's or a class's, whichever is worse.
fn slowest_known(baseline: &Value, env: &str) -> Map<String, Value> {
    let mut out = Map::new();
    let classes = baseline["classes"][env].as_object();
    for (key, value) in baseline["environments"][env]
        .as_object()
        .into_iter()
        .flatten()
    {
        let name = key.split('/').next().unwrap_or_default();
        if !is_timing_key(key) || !is_gated(baseline, env, name) {
            continue;
        }
        let worst = classes
            .into_iter()
            .flat_map(|c| c.values())
            .filter_map(|own| own[key].as_f64())
            .chain(value.as_f64())
            .reduce(|a, b| match HIGHER_IS_BETTER.contains(&name) {
                true => a.min(b),
                false => a.max(b),
            });
        if let Some(worst) = worst {
            out.insert(key.clone(), json!(worst));
        }
    }
    out
}

/// The timings of a run on an unknown class that are more than
/// [`UNKNOWN_CLASS_FACTOR`] times the slowest known class's, over the VMMs
/// together ([`group_ratio`]), or more than [`UNKNOWN_KEY_FACTOR`] times
/// on one VMM (named by key): no class's speed is that far from the
/// others', a fault is.
pub fn unknown_class_regressions(
    baseline: &Value,
    env: &str,
    results: &Results,
) -> Vec<GroupRegression> {
    let Comparison::Unknown(model) = Comparison::of(baseline, env, results) else {
        return Vec::new();
    };
    let slowest = slowest_known(baseline, env);
    let values = timing_values(results);
    let mut names: Vec<&str> = values.keys().filter_map(|k| k.split('/').next()).collect();
    names.dedup();
    let allowed_pct = (UNKNOWN_CLASS_FACTOR - 1.0) * 100.0;
    names
        .into_iter()
        .filter_map(|name| {
            let worse_pct = (group_ratio(name, &values, &slowest)? - 1.0) * 100.0;
            (worse_pct > allowed_pct).then(|| GroupRegression {
                name: name.to_string(),
                class: model.clone(),
                worse_pct,
                allowed_pct,
            })
        })
        .chain(values.iter().filter_map(|(key, value)| {
            let name = key.split('/').next()?;
            let one = Map::from_iter([(key.clone(), value.clone())]);
            let worse_pct = (group_ratio(name, &one, &slowest)? - 1.0) * 100.0;
            let allowed_pct = (UNKNOWN_KEY_FACTOR - 1.0) * 100.0;
            (worse_pct > allowed_pct).then(|| GroupRegression {
                name: key.clone(),
                class: model.clone(),
                worse_pct,
                allowed_pct,
            })
        }))
        .collect()
}

/// Learns runner class `class`'s baselines from `runs` on it
/// (`--learn-class`): each timing the default baseline of `env` has, the
/// median over the runs, unless a run was worse than it by more than the
/// environment's timing threshold; and per metric, a gate twice the spread of its
/// group ratio ([`group_ratio`]) over the runs against those medians, at
/// least [`CLASS_GATE_MIN_PCT`], rounded up, and left out when not below
/// the environment's timing threshold. Replaces what the class had.
pub fn learn_class(baseline: &mut Value, env: &str, class: &str, runs: &[Results]) -> Result {
    if runs.len() < LEARN_RUNS {
        return Err(format!(
            "a class is learned from {LEARN_RUNS} runs at least"
        ));
    }
    if let Some(r) = runs
        .iter()
        .find(|r| r.runner.as_ref().map(Runner::class).as_deref() != Some(class))
    {
        return Err(format!(
            "a run measured on runner class `{}`, not `{class}`",
            r.runner
                .as_ref()
                .map_or("(not recorded)".into(), Runner::class)
        ));
    }
    let default = baseline["environments"][env]
        .as_object()
        .filter(|d| !d.is_empty())
        .ok_or(format!(
            "no default baseline for `{env}` to learn a class for"
        ))?
        .clone();
    let each: Vec<Map<String, Value>> = runs.iter().map(timing_values).collect();
    let wide = timing_threshold_pct(baseline, env);
    let mut own = Map::new();
    for key in default.keys().filter(|k| is_timing_key(k)) {
        let mut values: Vec<f64> = each.iter().filter_map(|v| v.get(key)?.as_f64()).collect();
        if values.len() < runs.len() {
            continue;
        }
        let median = summarize(&mut values).0;
        let name = key.split('/').next().unwrap_or_default();
        let worst = if HIGHER_IS_BETTER.contains(&name) {
            median / values[0]
        } else {
            values[values.len() - 1] / median
        };
        // A timing that one of these runs already measured beyond the
        // threshold of its own median would fail the gate on this class
        // by noise alone: it keeps the default's value.
        if worst <= 1.0 + wide / 100.0 {
            own.insert(key.clone(), json!(median));
        }
    }
    if own.is_empty() {
        return Err(format!("these runs hold none of the timings of `{env}`"));
    }
    let names: std::collections::BTreeSet<&str> =
        own.keys().filter_map(|k| k.split('/').next()).collect();
    let mut gates = Map::new();
    for name in names {
        let ratios: Vec<f64> = each
            .iter()
            .filter_map(|v| group_ratio(name, v, &own))
            .collect();
        let (lo, hi) = ratios
            .iter()
            .fold((f64::MAX, 0.0f64), |(lo, hi), &r| (lo.min(r), hi.max(r)));
        let pct = (2.0 * (hi / lo - 1.0) * 100.0)
            .max(CLASS_GATE_MIN_PCT)
            .ceil();
        if ratios.len() == runs.len() && pct < wide && is_gated(baseline, env, name) {
            gates.insert(name.to_string(), json!(pct));
        }
    }
    let root = baseline
        .as_object_mut()
        .ok_or("baseline is not a JSON object")?;
    for (section, value) in [("classes", own), ("class_gates", gates)] {
        root.entry(section)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or(format!("baseline `{section}` is not an object"))?
            .entry(env)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or(format!("baseline `{section}.{env}` is not an object"))?
            .insert(class.to_string(), Value::Object(value));
    }
    Ok(())
}

/// A metric that got worse than allowed.
#[derive(Debug, PartialEq)]
pub struct Regression {
    pub key: String,
    pub baseline: f64,
    pub current: f64,
    pub allowed_pct: f64,
    /// The metric is better when higher ([`HIGHER_IS_BETTER`]).
    pub higher_is_better: bool,
}

impl Regression {
    fn worse_pct(&self) -> f64 {
        if self.higher_is_better {
            (self.baseline / self.current - 1.0) * 100.0
        } else {
            (self.current / self.baseline - 1.0) * 100.0
        }
    }

    /// The worst value the threshold allows.
    fn limit(&self) -> f64 {
        if self.higher_is_better {
            self.baseline / (1.0 + self.allowed_pct / 100.0)
        } else {
            self.baseline * (1.0 + self.allowed_pct / 100.0)
        }
    }
}

/// Compares `results` with the stored values for `env` and the run's
/// runner class ([`stored_values`]; lower is better,
/// but for [`HIGHER_IS_BETTER`], where worse by X % means the baseline is
/// X % above the value).
pub fn regressions(baseline: &Value, env: &str, results: &Results) -> Vec<Regression> {
    let stored = stored_values(baseline, env, results);
    let gates_timings = !matches!(
        Comparison::of(baseline, env, results),
        Comparison::Unknown(_)
    );
    let mut out = Vec::new();
    for m in results.metrics.iter().filter(|m| {
        m.guest == "rhizo"
            && is_gated(baseline, env, &m.name)
            && (gates_timings || !is_timing_key(&m.key()))
    }) {
        let Some(base) = stored.get(&m.key()).and_then(Value::as_f64) else {
            continue;
        };
        let r = Regression {
            key: m.key(),
            baseline: base,
            current: m.gated(),
            allowed_pct: threshold_pct(baseline, env, m),
            higher_is_better: HIGHER_IS_BETTER.contains(&m.name.as_str()),
        };
        let worse = if r.higher_is_better {
            r.current < r.limit()
        } else {
            r.current > r.limit()
        };
        if worse {
            out.push(r);
        }
    }
    out
}

/// Gated `rhizo` metrics stored for `env` that this run did not measure
/// although it measured something on their VMM: a figure lost to a crash
/// or a skipped step must fail the gate, not pass it (spec `benchmarks`).
pub fn missing(baseline: &Value, env: &str, results: &Results) -> Vec<String> {
    let measured: std::collections::BTreeSet<String> =
        results.metrics.iter().map(Metric::key).collect();
    let vmms: std::collections::BTreeSet<&str> = results
        .metrics
        .iter()
        .filter(|m| m.guest == "rhizo")
        .filter_map(|m| m.vmm.as_deref())
        .collect();
    let Some(stored) = baseline["environments"][env].as_object() else {
        return Vec::new();
    };
    stored
        .keys()
        .filter(|key| {
            let mut parts = key.split('/');
            let (name, guest, vmm) = (parts.next(), parts.next(), parts.next());
            guest == Some("rhizo")
                && vmm.is_some_and(|v| vmms.contains(v))
                && name.is_some_and(|n| is_gated(baseline, env, n))
                && !measured.contains(key.as_str())
        })
        .cloned()
        .collect()
}

/// For each metric gated on its lowest boot, what every boot read and how
/// many are over the limit: a loss that only some boots show stays visible.
/// On an unknown runner class the limit is the one of its VMMs together
/// ([`unknown_class_regressions`]).
fn boots_lines(baseline: &Value, env: &str, results: &Results) -> Vec<String> {
    let unknown = matches!(
        Comparison::of(baseline, env, results),
        Comparison::Unknown(_)
    );
    let stored = match unknown {
        true => slowest_known(baseline, env),
        false => stored_values(baseline, env, results),
    };
    let mut out = Vec::new();
    for m in results.metrics.iter().filter(|m| !m.boots.is_empty()) {
        let Some(base) = stored.get(&m.key()).and_then(Value::as_f64) else {
            continue;
        };
        let limit = match unknown {
            true => base * UNKNOWN_CLASS_FACTOR,
            false => base * (1.0 + threshold_pct(baseline, env, m) / 100.0),
        };
        let over = m.boots.iter().filter(|&&v| v > limit).count();
        let read: Vec<String> = m.boots.iter().map(|v| format!("{v:.1}")).collect();
        out.push(format!(
            "boots of {}: {} {} ({over} of {} over {limit:.1})",
            m.key(),
            read.join(", "),
            m.unit,
            m.boots.len()
        ));
        if 2 * over > m.boots.len() {
            out.push(format!("most boots over the limit: {}", m.key()));
        }
    }
    out
}

/// A line for each gated metric under half its baseline, or over twice where
/// higher is better: a large loss there would pass (change
/// `say-when-far-below`). On an unknown runner class only for counts: its
/// timings differ by the machine alone.
fn far_better_lines(baseline: &Value, env: &str, results: &Results) -> Vec<String> {
    let stored = stored_values(baseline, env, results);
    let unknown = matches!(
        Comparison::of(baseline, env, results),
        Comparison::Unknown(_)
    );
    let mut out = Vec::new();
    for m in results.metrics.iter().filter(|m| m.guest == "rhizo") {
        let (key, now) = (m.key(), m.gated());
        let base = stored.get(&key).and_then(Value::as_f64).unwrap_or(0.0);
        let far = match HIGHER_IS_BETTER.contains(&m.name.as_str()) {
            true => now > 2.0 * base,
            false => 2.0 * now < base,
        };
        if base > 0.0
            && far
            && is_gated(baseline, env, &m.name)
            && !(unknown && is_timing_key(&key))
        {
            out.push(format!(
                "baseline left behind: {key} reads {now:.1} {}, baseline {base:.1}",
                m.unit
            ));
        }
    }
    out
}

/// Fails if `env` stores no baseline of any figure of the run: a check that
/// compared nothing would pass whatever was measured.
fn something_to_compare(baseline: &Value, env: &str, results: &Results) -> Result {
    let stored = stored_values(baseline, env, results);
    if results
        .metrics
        .iter()
        .any(|m| stored.contains_key(&m.key()))
    {
        return Ok(());
    }
    Err(Failure::new("bench", "nothing to compare with")
        .location(format!("{BASELINE} (`environments.{env}`)"))
        .expected("a baseline of at least one figure of the run")
        .actual(format!("none in environment `{env}`"))
        .hint(
            "name the environment that holds them: `--env ci` on x86_64, `--env ci-arm` on \
             AArch64",
        )
        .reproduce(format!("cargo xtask bench --env {env} --check"))
        .into_error())
}

fn check_baseline(env: &str, results: &Results) -> Result {
    let baseline = load_baseline()?;
    something_to_compare(&baseline, env, results)?;
    let invalid = invalid_class_entries(&baseline, env);
    if !invalid.is_empty() {
        return Err(Failure::new("bench", "runner-class baselines not allowed")
            .location(format!("{BASELINE} (`classes.{env}`)"))
            .expected(
                "timings the default baseline of the environment also has, and gates of \
                 timings of the class below the environment's timing threshold",
            )
            .actual(invalid.join("; "))
            .hint(
                "a class re-values timings and narrows their gates only (bench/README.md, \
                 \"Runner classes\")",
            )
            .reproduce(format!("cargo xtask bench --env {env} --check"))
            .into_error());
    }
    let comparison = Comparison::of(&baseline, env, results);
    let timed = results
        .metrics
        .iter()
        .any(|m| m.guest == "rhizo" && is_timing_key(&m.key()));
    if timed {
        report::text(&comparison.note());
        for line in boots_lines(&baseline, env, results) {
            report::text(&line);
        }
    }
    for line in far_better_lines(&baseline, env, results) {
        report::text(&line);
    }
    let against = match &comparison {
        Comparison::Class(class) => format!("environment `{env}`, runner class `{class}`"),
        Comparison::Unknown(_) | Comparison::Default => format!("environment `{env}`"),
    };
    let found = regressions(&baseline, env, results);
    let grouped = group_regressions(&baseline, env, results);
    let unknown = unknown_class_regressions(&baseline, env, results);
    let lost = missing(&baseline, env, results);
    if found.is_empty() && grouped.is_empty() && unknown.is_empty() && lost.is_empty() {
        report::text(&format!(
            "benchmark gate: every metric is within its threshold for `{env}`"
        ));
        return Ok(());
    }
    let errors: Vec<String> = found
        .iter()
        .map(|r| {
            Failure::new("bench", format!("benchmark regression: {}", r.key))
                .location(format!("{BASELINE} ({against})"))
                .expected(format!(
                    "{} {:.3} (baseline {:.3}, {:.0}% worse at most)",
                    if r.higher_is_better {
                        "at least"
                    } else {
                        "at most"
                    },
                    r.limit(),
                    r.baseline,
                    r.allowed_pct
                ))
                .actual(format!("{:.3} ({:.1}% worse)", r.current, r.worse_pct()))
                .hint(format!(
                    "find what made it slower; if the regression is intended, justify it in the \
                     pull request and run `cargo xtask bench --env {env} --update-baseline`"
                ))
                .reproduce(format!("cargo xtask bench --env {env} --check"))
                .into_error()
        })
        .chain(grouped.iter().map(|g| {
            Failure::new("bench", format!("benchmark regression: {}", g.name))
                .location(format!("{BASELINE} (`class_gates.{env}.{}`)", g.class))
                .expected(format!(
                    "at most {:.0}% worse than runner class `{}` over its VMMs together",
                    g.allowed_pct, g.class
                ))
                .actual(format!(
                    "{:.1}% worse (geometric mean over the VMMs)",
                    g.worse_pct
                ))
                .hint(format!(
                    "find what made it slower; if the regression is intended, justify it in the \
                     pull request and learn the class again (`cargo xtask bench --env {env} \
                     --learn-class {} --from ...`, bench/README.md)",
                    g.class
                ))
                .reproduce(format!("cargo xtask bench --env {env} --check"))
                .into_error()
        }))
        .chain(unknown.iter().map(|g| {
            // A name is checked over its VMMs, a key on its own one.
            let over = |g: &GroupRegression| match g.name.contains('/') {
                true => "on its VMM",
                false => "over the VMMs together (geometric mean)",
            };
            Failure::new("bench", format!("benchmark regression: {}", g.name))
                .location(format!(
                    "{BASELINE} (`environments.{env}` and `classes.{env}`)"
                ))
                .expected(format!(
                    "at most {} times the slowest known runner class {}, on unknown runner \
                     class {}",
                    1.0 + g.allowed_pct / 100.0,
                    over(g),
                    g.class
                ))
                .actual(format!(
                    "{:.2} times, {}",
                    1.0 + g.worse_pct / 100.0,
                    over(g)
                ))
                .hint(
                    "no runner class is that slow: find what made it slower (bench/README.md, \
                     \"Runner classes\")",
                )
                .reproduce(format!("cargo xtask bench --env {env} --check"))
                .into_error()
        }))
        .chain(lost.iter().map(|key| {
            let why: Vec<String> = results
                .skipped
                .iter()
                .map(|(what, reason)| {
                    format!(
                        "{what}: {}",
                        reason.lines().take(12).collect::<Vec<_>>().join(" | ")
                    )
                })
                .collect();
            Failure::new("bench", format!("benchmark not measured: {key}"))
                .location(format!("{BASELINE} (environment `{env}`)"))
                .expected("a value, as the baseline has one")
                .actual(if why.is_empty() {
                    "missing from the results".to_string()
                } else {
                    format!("missing; skipped steps: {}", why.join("; "))
                })
                .hint(
                    "a benchmark that crashed or was skipped is a failure: fix it; if the \
                     metric was removed on purpose, remove it from the baseline in the same \
                     pull request",
                )
                .reproduce(format!("cargo xtask bench --env {env} --check"))
                .into_error()
        }))
        .collect();
    Err(errors.join("\n"))
}

fn update_baseline(env: &str, class: Option<&str>, results: &Results) -> Result {
    let mut baseline = load_baseline()?;
    if let Some(class) = class {
        add_class(&mut baseline, env, class, results)?;
        let text = serde_json::to_string_pretty(&baseline).expect("serializable");
        fs::write(baseline_path(), text + "\n")
            .map_err(|e| format!("cannot write baseline: {e}"))?;
        report::text(&format!(
            "runner class `{class}` added to `{env}` in {BASELINE}: a baseline change, which \
             needs the owner's approval in its pull request"
        ));
        return Ok(());
    }
    let stored = baseline["environments"]
        .as_object_mut()
        .ok_or("baseline has no `environments` object")?
        .entry(env)
        .or_insert_with(|| json!({}));
    for m in results.metrics.iter().filter(|m| m.guest == "rhizo") {
        stored[m.key()] = json!(m.gated());
    }
    let text = serde_json::to_string_pretty(&baseline).expect("serializable");
    fs::write(baseline_path(), text + "\n").map_err(|e| format!("cannot write baseline: {e}"))?;
    report::text(&format!("baseline for `{env}` updated in {BASELINE}"));
    Ok(())
}

/// Creates the baselines of a new runner class from a run on it
/// (`--update-baseline --class`): the run's timings that the default
/// baseline of `env` has. It never changes a class that exists, and the
/// run must have been measured on that class.
fn add_class(baseline: &mut Value, env: &str, class: &str, results: &Results) -> Result {
    let measured = results.runner.as_ref().map(Runner::class);
    if measured.as_deref() != Some(class) {
        return Err(format!(
            "these results were measured on runner class `{}`, not `{class}`",
            measured.as_deref().unwrap_or("(not recorded)")
        ));
    }
    if !baseline["classes"][env][class].is_null() {
        return Err(format!(
            "runner class `{class}` already has baselines for `{env}`: change them by hand, \
             with a justification, in a reviewed pull request"
        ));
    }
    let default = baseline["environments"][env]
        .as_object()
        .filter(|d| !d.is_empty())
        .ok_or(format!("no default baseline for `{env}` to add a class to"))?;
    let own: Map<String, Value> = results
        .metrics
        .iter()
        .filter(|m| m.guest == "rhizo" && is_timing_key(&m.key()) && default.contains_key(&m.key()))
        .map(|m| (m.key(), json!(m.gated())))
        .collect();
    if own.is_empty() {
        return Err(format!("these results hold none of the timings of `{env}`"));
    }
    let root = baseline
        .as_object_mut()
        .ok_or("baseline is not a JSON object")?;
    let classes = root.entry("classes").or_insert_with(|| json!({}));
    classes
        .as_object_mut()
        .ok_or("baseline `classes` is not an object")?
        .entry(env)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(format!("baseline `classes.{env}` is not an object"))?
        .insert(class.to_string(), Value::Object(own));
    Ok(())
}

// ---------------------------------------------------------------------------
// README chart
// ---------------------------------------------------------------------------

fn vmm_label(id: &str) -> &str {
    match id {
        "qemu-virt" => "QEMU virt",
        "qemu-microvm" => "QEMU microvm",
        "qemu-q35" => "QEMU q35",
        "firecracker" => "Firecracker",
        "cloud-hypervisor" => "Cloud Hypervisor",
        other => other,
    }
}

/// Path of the generated chart, relative to the workspace root.
const CHART: &str = "bench/boot-time.svg";
const CHART_DARK: &str = "bench/boot-time-dark.svg";

/// Order in which VMMs appear in the chart.
const CHART_VMMS: [&str; 4] = [
    "firecracker",
    "cloud-hypervisor",
    "qemu-microvm",
    "qemu-q35",
];

fn median_of<'a>(ready: &[&'a Metric], guest: &str, vmm: &str) -> Option<&'a Metric> {
    ready
        .iter()
        .copied()
        .find(|m| m.guest == guest && m.vmm.as_deref() == Some(vmm))
}

/// Horizontal grouped bar chart (one group per VMM, Rhizo vs Linux), as SVG,
/// for a light or a dark page: no single grey reads at WCAG AA (4.5:1) on
/// both GitHub's white and its #0d1117, so each theme gets its own text.
pub fn chart_svg(results: &Results, dark: bool) -> String {
    const WIDTH: f64 = 760.0;
    const LABEL_W: f64 = 150.0;
    const RIGHT_W: f64 = 150.0;
    const BAR_H: f64 = 16.0;
    const GROUP_H: f64 = 56.0;
    const TOP: f64 = 70.0;
    // Margin around everything, so nothing touches the image's edge.
    const PAD: f64 = 12.0;
    const RHIZO: &str = "#2563eb";
    const LINUX: &str = "#f97316";
    // Bar outlines: orange alone is 2.8:1 on white, its outline 5.2:1 (WCAG
    // asks 3:1 of graphics).
    let linux_edge = if dark { LINUX } else { "#c2410c" };
    // 6.2:1 on white, 6.6:1 on #0d1117.
    let text = if dark { "#9ba7b3" } else { "#57606a" };
    // The speed-up label in Rhizo's blue: 5.2:1 on white; on the dark page
    // that blue is 3.7:1, so a lighter one (7.5:1).
    let accent = if dark { "#58a6ff" } else { RHIZO };

    let ready: Vec<&Metric> = results
        .metrics
        .iter()
        .filter(|m| m.name == "boot.time_to_ready_ms")
        .collect();
    let vmms: Vec<&str> = CHART_VMMS
        .iter()
        .copied()
        .filter(|v| {
            median_of(&ready, "rhizo", v).is_some() || median_of(&ready, "linux", v).is_some()
        })
        .collect();
    let max = ready.iter().map(|m| m.median).fold(1.0, f64::max);
    let plot_w = WIDTH - LABEL_W - RIGHT_W;
    let height = TOP + GROUP_H * vmms.len() as f64 + 40.0 + 2.0 * PAD;
    let full = WIDTH + 2.0 * PAD;

    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{full}\" height=\"{height}\" \
         viewBox=\"0 0 {full} {height}\" role=\"img\" font-family=\"-apple-system, Segoe UI, Helvetica, Arial, sans-serif\" \
         font-size=\"13\" fill=\"{text}\">\n  <title>Boot time: Rhizo against a reference Linux guest</title>\n  \
         <desc>Time from launching the VMM to the guest being ready, median, lower is better, per VMM: \
         Rhizo bars next to the reference Linux guest's, with the speed-up.</desc>\n"
    );
    svg += &format!(
        "  <text x=\"{PAD}\" y=\"{}\" font-size=\"16\" font-weight=\"600\">Time from VMM launch to guest ready \
         (median, lower is better)</text>\n",
        22.0 + PAD
    );
    for (i, (label, color)) in [("Rhizo", RHIZO), ("Linux (reference guest)", LINUX)]
        .iter()
        .enumerate()
    {
        let x = PAD + i as f64 * 120.0;
        let edge = if i == 0 { RHIZO } else { linux_edge };
        svg += &format!(
            "  <rect x=\"{x}\" y=\"{}\" width=\"12\" height=\"12\" rx=\"2\" fill=\"{color}\" stroke=\"{edge}\"/>\n  \
             <text x=\"{}\" y=\"{}\">{label}</text>\n",
            36.0 + PAD,
            x + 18.0,
            47.0 + PAD
        );
    }
    for (row, vmm) in vmms.iter().enumerate() {
        let y0 = PAD + TOP + row as f64 * GROUP_H;
        svg += &format!(
            "  <text x=\"{}\" y=\"{}\" text-anchor=\"end\" font-weight=\"600\">{}</text>\n",
            PAD + LABEL_W - 12.0,
            y0 + BAR_H + 4.0,
            vmm_label(vmm)
        );
        let rhizo = median_of(&ready, "rhizo", vmm);
        let linux = median_of(&ready, "linux", vmm);
        for (k, (metric, color, edge)) in [(rhizo, RHIZO, RHIZO), (linux, LINUX, linux_edge)]
            .into_iter()
            .enumerate()
        {
            let y = y0 + k as f64 * (BAR_H + 4.0);
            let x = PAD + LABEL_W;
            match metric {
                Some(m) => {
                    let w = (m.median / max * plot_w).max(2.0);
                    svg += &format!(
                        "  <rect x=\"{x}\" y=\"{y}\" width=\"{w:.1}\" height=\"{BAR_H}\" rx=\"3\" fill=\"{color}\" stroke=\"{edge}\"/>\n  \
                         <text x=\"{:.1}\" y=\"{:.1}\">{:.1} ms</text>\n",
                        x + w + 6.0,
                        y + BAR_H - 3.0,
                        m.median
                    );
                }
                None => {
                    svg += &format!(
                        "  <text x=\"{x}\" y=\"{:.1}\" font-style=\"italic\">not measured</text>\n",
                        y + BAR_H - 3.0
                    );
                }
            }
        }
        if let (Some(r), Some(l)) = (rhizo, linux) {
            svg += &format!(
                "  <text x=\"{}\" y=\"{}\" text-anchor=\"end\" font-weight=\"600\" fill=\"{accent}\">{:.0}× faster</text>\n",
                PAD + WIDTH,
                y0 + BAR_H + 4.0,
                l.median / r.median
            );
        }
    }
    svg += &format!(
        "  <text x=\"{PAD}\" y=\"{}\" font-size=\"12\">Environment: {}, KVM: {}, {}. \
         Generated by cargo xtask bench --readme.</text>\n</svg>\n",
        height - 10.0 - PAD,
        results.environment,
        if results.kvm { "yes" } else { "no" },
        results.date
    );
    svg
}

/// Markdown for the README benchmark section.
pub fn readme_section(results: &Results) -> String {
    let ready: Vec<&Metric> = results
        .metrics
        .iter()
        .filter(|m| m.name == "boot.time_to_ready_ms")
        .collect();
    let mut s = String::new();
    s += "Time from launching the VMM to the guest being ready (median, lower is better).\n";
    s += "Rhizo prints its ready line at the end of boot; the reference is Firecracker's\n";
    s += "CI Linux guest kernel with a minimal `/init` that prints the same line, booted\n";
    s += "on the same machine with the same timing method.\n\n";
    if ready.is_empty() {
        s += "_No timing results yet._\n";
        return s;
    }
    s += &format!(
        "<picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"{CHART_DARK}\">\
         <img src=\"{CHART}\" alt=\"Boot time: Rhizo vs a reference Linux guest\"></picture>\n\n"
    );
    s += "| VMM | Rhizo median (ms) | Rhizo p90 (ms) | Linux median (ms) | Linux p90 (ms) | Runs |\n";
    s += "|---|---:|---:|---:|---:|---:|\n";
    let cell = |m: Option<&Metric>, p90: bool| {
        m.map_or_else(
            || "—".to_string(),
            |m| format!("{:.1}", if p90 { m.p90 } else { m.median }),
        )
    };
    for vmm in CHART_VMMS {
        let rhizo = median_of(&ready, "rhizo", vmm);
        let linux = median_of(&ready, "linux", vmm);
        if rhizo.is_none() && linux.is_none() {
            continue;
        }
        s += &format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            vmm_label(vmm),
            cell(rhizo, false),
            cell(rhizo, true),
            cell(linux, false),
            cell(linux, true),
            rhizo.or(linux).map_or(0, |m| m.runs)
        );
    }
    s += &comparison_table(results);
    s += &architectures_table(results);
    s += &format!(
        "\nEnvironment: `{}`, KVM: {}, measured {}. Regenerate with\n`cargo xtask bench --readme`.\n",
        results.environment,
        if results.kvm { "yes" } else { "no (emulated)" },
        results.date
    );
    s
}

/// Rhizo cells against existing mechanisms on the same machine (spec
/// `comparisons`): cell figures measured with Rhizo running in Firecracker,
/// next to a Linux guest in Firecracker and Linux processes on the host.
pub fn comparison_table(results: &Results) -> String {
    let find = |name: &str, guest: &str, vmm: &str| {
        results
            .metrics
            .iter()
            .find(|m| m.name == name && m.guest == guest && m.vmm.as_deref() == Some(vmm))
    };
    let time = |m: Option<&Metric>| match m {
        None => "—".to_string(),
        Some(m) => {
            let us = match m.unit.as_str() {
                "ms" => m.median * 1000.0,
                "ns" => m.median / 1000.0,
                _ => m.median,
            };
            if us >= 1000.0 {
                format!("{:.2} ms", us / 1000.0)
            } else {
                format!("{us:.1} µs")
            }
        }
    };
    let cell = |name: &str| time(find(name, "rhizo", "firecracker"));
    let process = |name: &str, vmm: &str| time(find(name, "linux-process", vmm));
    let criu = find("snapshot.restore_ms", "criu", "host");
    // The same operation by a cell and by a Linux process, in the same kind of
    // VM (design D3 of `add-fair-comparisons`).
    let fair = [
        (
            "The `fork` call, holding 50 MiB written",
            cell("cell.fork_us"),
            process("process.fork_call_us", "firecracker"),
            process("process.fork_call_us", "host"),
        ),
        (
            "Fork, then the child writes all 50 MiB and exits",
            cell("cell.fork_touch_us"),
            process("process.fork_touch_us", "firecracker"),
            process("process.fork_touch_us", "host"),
        ),
        (
            "Start a program and run it to its exit (`hello`)",
            cell("cell.run_us"),
            process("process.spawn_us", "firecracker"),
            process("process.spawn_us", "host"),
        ),
        (
            "Resume a suspended 8 MiB program: lazy / eager (CRIU on the host)",
            format!(
                "{} / {}",
                cell("cell.resume_us"),
                cell("cell.resume_eager_us")
            ),
            "—".into(),
            criu.map_or("—".into(), |m| format!("{} (CRIU)", time(Some(m)))),
        ),
    ];
    // Whole VMs and sandboxes: a larger scope than a cell, shown for scale.
    let whole = [
        (
            "Start a program and run it to its exit (`hello`)",
            cell("cell.run_us"),
            time(find("boot.time_to_ready_ms", "linux", "firecracker")),
            time(find("sandbox.run_ms", "gvisor", "runsc")),
        ),
        (
            "Resume a suspended environment until it runs (eager for the cell)",
            cell("cell.resume_eager_us"),
            time(find("snapshot.restore_ms", "linux", "firecracker")),
            time(find("snapshot.restore_ms", "gvisor", "runsc")),
        ),
    ];
    if fair
        .iter()
        .chain(&whole)
        .all(|r| r.1 == "—" || r.1 == "— / —")
    {
        return String::new();
    }
    let mut s = String::from(
        "\n### A cell against a Linux process, in the same kind of VM\n\n\
         Same machine, same run. Rhizo runs inside Firecracker, and so does the Linux \
         guest of the middle column (the same static programs, as its `/init`): both \
         sides pay the same virtualization. The last column is the same program on the \
         host, one layer of virtualization less. Lazy resume brings pages back on first \
         touch; eager restores every page before the program runs.\n\n\
         | Operation | Rhizo cell | Linux process, same VM | Linux process, host |\n\
         |---|---:|---:|---:|\n",
    );
    for (what, rhizo, vm, host) in fair {
        s += &format!("| {what} | {rhizo} | {vm} | {host} |\n");
    }
    s += "\n### Whole VMs and sandboxes, for scale\n\n\
          A microVM or a sandbox starts or restores a whole environment (a VM, or a \
          sandbox process with its own kernel), a larger scope than a cell: these \
          figures show the scale, not a like-for-like speed-up. The microVM is a Linux \
          guest in Firecracker (boot to its first output, or a snapshot restored by a new \
          Firecracker process); the gVisor sandbox runs on the host.\n\n\
          | Operation | Rhizo cell | Firecracker microVM | gVisor sandbox |\n\
          |---|---:|---:|---:|\n";
    for (what, rhizo, firecracker, gvisor) in whole {
        s += &format!("| {what} | {rhizo} | {firecracker} | {gvisor} |\n");
    }
    let (cold, warm) = (
        find("workload.python_cold_us", "rhizo", "firecracker"),
        find("workload.python_warm_us", "rhizo", "firecracker"),
    );
    let cpython = |guest: &str| {
        (
            find("workload.cpython_cold_us", guest, "firecracker"),
            find("workload.cpython_warm_us", guest, "firecracker"),
        )
    };
    let (cpy_cold, cpy_warm) = cpython("rhizo");
    let (linux_cold, linux_warm) = cpython("linux-process");
    let numpy = |guest: &str| {
        (
            find("workload.numpy_cold_us", guest, "firecracker"),
            find("workload.numpy_warm_us", guest, "firecracker"),
        )
    };
    let (np_cold, np_warm) = numpy("rhizo");
    let (np_linux_cold, np_linux_warm) = numpy("linux-process");
    let (node_cold, node_warm) = (
        find("workload.node_cold_us", "rhizo", "firecracker"),
        find("workload.node_warm_us", "rhizo", "firecracker"),
    );
    let node_linux = find("workload.node_cold_us", "linux-process", "firecracker");
    if [
        (cold, warm),
        (cpy_cold, cpy_warm),
        (np_cold, np_warm),
        (node_cold, node_warm),
    ]
    .iter()
    .any(|(c, w)| c.is_some() && w.is_some())
    {
        s += "\n### A real interpreter\n";
    }
    if let (Some(c), Some(w)) = (cpy_cold, cpy_warm) {
        s += &format!(
            "\nCPython (static, 3.13.18) answering one agent tool call \
             (`cells/python/agent_demo.py`: JSON, regular expressions, dates; the standard \
             library it imports compiled in the cell's own files), in a cell and as a Linux \
             process in the same Firecracker VM:\n\n\
             | Started | Rhizo cell | Linux process |\n|---|---:|---:|\n\
             | Cold, from its executable (interpreter start, imports, warm-up) | {} | {} |\n\
             | Forked from an interpreter frozen (cell) or kept (process) after the warm-up \
             | {} ({:.1}× faster) | {} |\n",
            time(cpy_cold),
            time(linux_cold),
            time(cpy_warm),
            c.median / w.median,
            time(linux_warm)
        );
    }
    if let (Some(c), Some(w)) = (cold, warm) {
        s += &format!(
            "\nMicroPython (static, v1.24.1) answering one request \
             (`cells/python/rhizo_demo.py`, imported from the cell's own files), in a cell \
             in Firecracker:\n\n\
             | Started | Time |\n|---|---:|\n\
             | Cold, from its executable (interpreter start, imports, warm-up) | {} |\n\
             | Forked from a template frozen after the warm-up | {} ({:.1}× faster) |\n",
            time(cold),
            time(warm),
            c.median / w.median
        );
    }
    if let (Some(c), Some(w)) = (np_cold, np_warm) {
        s += &format!(
            "\nnumpy and its OpenBLAS, installed from their PyPI wheels into a dynamically \
             linked CPython, computing on arrays (`cells/python/numpy_demo.py`: a linear \
             solve, a ufunc, a matrix product), in a cell and as a Linux process in the same \
             Firecracker VM:\n\n\
             | Started | Rhizo cell | Linux process |\n|---|---:|---:|\n\
             | Cold (interpreter start, `import numpy`, compute) | {} | {} |\n\
             | Forked from an interpreter frozen (cell) or kept (process) after \
             `import numpy` | {} ({:.1}× faster) | {} |\n",
            time(np_cold),
            time(np_linux_cold),
            time(np_warm),
            c.median / w.median,
            time(np_linux_warm)
        );
    }
    if let (Some(c), Some(w)) = (node_cold, node_warm) {
        s += &format!(
            "\nNode.js (the official build, dynamically linked, run unmodified with \
             `--jitless`) answering one agent tool call (`cells/node/demo.js`), in a cell \
             and as a Linux process in the same Firecracker VM (Node.js cannot fork itself, \
             so the process has no warm row):\n\n\
             | Started | Rhizo cell | Linux process |\n|---|---:|---:|\n\
             | Cold, from its executable (`ld.so`, V8 start-up, warm-up) | {} | {} |\n\
             | Forked from Node.js frozen after its warm-up | {} ({:.1}× faster) | — |\n",
            time(node_cold),
            time(node_linux),
            time(node_warm),
            c.median / w.median
        );
    }
    s
}

/// Operations of the instruction table, in the order shown.
const ARCH_ROWS: [(&str, &str); 12] = [
    (
        "cell.syscall_insns",
        "One system call round trip (`getpid`)",
    ),
    ("cell.switch_insns", "Switch between two cells"),
    ("cell.spawn_insns", "Create the `hello` cell"),
    ("cell.run_insns", "Run `hello` from start to exit"),
    ("cell.fork_insns", "Fork a cell holding 50 MiB"),
    ("cell.suspend_insns", "Suspend an 8 MiB cell"),
    ("cell.resume_insns", "Resume it, lazily"),
    ("cell.resume_eager_insns", "Resume it, eagerly"),
    ("cell.pipe_rtt_insns", "Pipe round trip"),
    ("cell.loopback_rtt_insns", "Loopback TCP round trip"),
    ("workload.cold_insns", "A static glibc program, cold"),
    (
        "workload.warm_insns",
        "The same, forked from a warm template",
    ),
];

/// Retired instructions per operation under QEMU `-icount` on both
/// architectures, when the results hold AArch64's (the AArch64 CI job
/// merged with `--from`; change `add-aarch64-bench`).
pub fn architectures_table(results: &Results) -> String {
    let find = |name: &str, vmm: &str| {
        results
            .metrics
            .iter()
            .find(|m| m.name == name && m.guest == "rhizo" && m.vmm.as_deref() == Some(vmm))
    };
    let count = |m: Option<&Metric>| {
        m.map_or_else(
            || "—".to_string(),
            |m| {
                // Thousands separated by commas, as the other tables write them.
                let digits = format!("{:.0}", m.median);
                let mut out = String::new();
                for (i, c) in digits.chars().enumerate() {
                    if i > 0 && (digits.len() - i) % 3 == 0 {
                        out.push(',');
                    }
                    out.push(c);
                }
                out
            },
        )
    };
    let rows: Vec<String> = ARCH_ROWS
        .iter()
        .filter_map(|&(name, what)| {
            let arm = find(name, "qemu-virt-icount")?;
            Some(format!(
                "| {what} | {} | {} |\n",
                count(find(name, "qemu-microvm-icount")),
                count(Some(arm))
            ))
        })
        .collect();
    if rows.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "\n### Both architectures, in instructions\n\n\
         Retired instructions per operation, counted under QEMU with `-icount` (the same \
         on every run and every host): x86_64 on `microvm`, AArch64 on `virt`. \
         GitHub's ARM64 runners have no KVM, so AArch64 has no timings from CI.\n\n\
         | Operation | x86_64 | AArch64 |\n|---|---:|---:|\n",
    );
    for row in rows {
        s += &row;
    }
    s
}

fn update_readme(results: &Results) -> Result {
    let path = workspace_root().join("README.md");
    let text = fs::read_to_string(&path).map_err(|e| format!("cannot read README.md: {e}"))?;
    let new = replace_section(&text, &readme_section(results))?;
    fs::write(&path, new).map_err(|e| format!("cannot write README.md: {e}"))?;
    for (file, dark) in [(CHART, false), (CHART_DARK, true)] {
        let chart = workspace_root().join(file);
        fs::write(&chart, chart_svg(results, dark))
            .map_err(|e| format!("cannot write {}: {e}", chart.display()))?;
    }
    report::text("README.md benchmark section updated");
    Ok(())
}

fn replace_section(text: &str, body: &str) -> Result<String> {
    let start = text
        .find(README_START)
        .ok_or("README.md has no `<!-- bench:start -->` marker")?;
    let end = text
        .find(README_END)
        .ok_or("README.md has no `<!-- bench:end -->` marker")?;
    Ok(format!(
        "{}{README_START}\n{body}{}",
        &text[..start],
        &text[end..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparison_table_puts_each_mechanism_in_its_column() {
        let mut fork = metric("cell.fork_us", "rhizo", Some("firecracker"), 1.5);
        fork.unit = "us".into();
        let mut process = metric(
            "process.fork_call_us",
            "linux-process",
            Some("host"),
            1700.0,
        );
        process.unit = "us".into();
        let mut in_vm = metric(
            "process.fork_call_us",
            "linux-process",
            Some("firecracker"),
            0.6,
        );
        in_vm.unit = "us".into();
        let results = Results {
            environment: "ci".into(),
            date: "today".into(),
            kvm: true,
            metrics: vec![
                fork,
                process,
                in_vm,
                metric("snapshot.restore_ms", "criu", Some("host"), 45.0),
                metric("snapshot.restore_ms", "linux", Some("firecracker"), 12.5),
                metric("snapshot.restore_ms", "gvisor", Some("runsc"), 120.0),
            ],
            skipped: Vec::new(),
            runner: None,
        };
        let table = comparison_table(&results);
        assert!(
            table.contains(
                "| The `fork` call, holding 50 MiB written | 1.5 µs | 0.6 µs | 1.70 ms |"
            ),
            "{table}"
        );
        assert!(
            table.contains(
                "| Resume a suspended environment until it runs (eager for the cell) | — | \
                 12.50 ms | 120.00 ms |"
            ),
            "{table}"
        );
        assert!(table.contains("| — / — | — | 45.00 ms (CRIU) |"), "{table}");
        let empty = Results {
            metrics: Vec::new(),
            ..results
        };
        assert_eq!(comparison_table(&empty), "", "no cell figures, no table");
    }

    fn metric(name: &str, guest: &str, vmm: Option<&str>, median: f64) -> Metric {
        Metric {
            name: name.into(),
            guest: guest.into(),
            vmm: vmm.map(Into::into),
            unit: "ms".into(),
            median,
            p90: median,
            runs: 5,
            boots: Vec::new(),
        }
    }

    #[test]
    fn a_check_without_a_baseline_fails() {
        let icount = Some("qemu-microvm-icount");
        let run = results(vec![metric("cell.spawn_insns", "rhizo", icount, 100.0)]);
        let baseline = json!({"environments": {
            "ci": {"cell.spawn_insns/rhizo/qemu-microvm-icount": 90.0},
            "ci-arm": {"cell.spawn_insns/rhizo/qemu-virt-icount": 90.0},
            "dedicated": {},
        }});
        assert!(something_to_compare(&baseline, "ci", &run).is_ok());
        // Empty, never stored, and of figures the run does not have.
        for env in ["dedicated", "local", "ci-arm"] {
            let e = something_to_compare(&baseline, env, &run).unwrap_err();
            assert!(e.contains("--env ci"), "{env}: {e}");
        }
    }

    fn results(metrics: Vec<Metric>) -> Results {
        Results {
            environment: "ci".into(),
            date: "2026-11-19".into(),
            kvm: true,
            metrics,
            skipped: vec![],
            runner: None,
        }
    }

    #[test]
    fn median_and_p90() {
        assert_eq!(summarize(&mut [3.0, 1.0, 2.0]), (2.0, 3.0));
        assert_eq!(summarize(&mut [4.0, 1.0, 3.0, 2.0]), (2.5, 4.0));
        let mut ten: Vec<f64> = (1..=10).map(f64::from).collect();
        assert_eq!(summarize(&mut ten), (5.5, 9.0));
    }

    #[test]
    fn a_lost_figure_fails_the_gate() {
        let baseline = json!({
            "environments": {"ci": {
                "cell.run_us/rhizo/qemu-microvm": 7.0,
                "cell.fork_us/rhizo/qemu-microvm": 1.4,
                "cell.fork_us/rhizo/firecracker": 1.4,
                "boot.time_to_ready_ms/rhizo/qemu-microvm": 40.0
            }},
            "ungated": {"ci": ["boot.time_to_ready_ms"]}
        });
        let metric = |name: &str, vmm: &str| Metric {
            name: name.into(),
            guest: "rhizo".into(),
            vmm: Some(vmm.into()),
            unit: "us".into(),
            median: 1.0,
            p90: 1.0,
            runs: 1,
            boots: Vec::new(),
        };
        let results = Results {
            environment: "ci".into(),
            date: String::new(),
            kvm: true,
            metrics: vec![metric("cell.run_us", "qemu-microvm")],
            skipped: vec![("cells/qemu-microvm".into(), "PANIC".into())],
            runner: None,
        };
        // Lost on a VMM that ran; not on one this run did not measure, and
        // not for an ungated metric.
        assert_eq!(
            missing(&baseline, "ci", &results),
            ["cell.fork_us/rhizo/qemu-microvm"]
        );
    }

    #[test]
    fn a_panic_of_the_guest_is_a_failure() {
        let skipped = |why: &str| Results {
            skipped: vec![("cells/qemu-microvm".into(), why.into())],
            ..results(Vec::new())
        };
        assert_eq!(no_panics(&skipped("no KVM clock")), Ok(()));
        let console = "no `rhizo-cell` line (Failed); output:\nPANIC at kernel/src/a.rs:4:2: x\n";
        let why = no_panics(&skipped(console)).unwrap_err();
        assert!(why.contains("cells/qemu-microvm"), "{why}");
        assert!(why.contains("kernel/src/a.rs:4:2"), "{why}");
        let console = "the run failed; output:\nEXCEPTION: page fault (vector 14) at rip 0xf00\n";
        assert!(no_panics(&skipped(console)).unwrap_err().contains("0xf00"));
    }

    #[test]
    fn regression_gate_uses_thresholds_per_kind() {
        let baseline = json!({
            "thresholds_pct": {"deterministic": 1, "timing": {"ci": 50, "dedicated": 5}},
            "environments": {"ci": {
                "boot.time_to_ready_ms/rhizo/qemu-microvm": 10.0,
                "image.size_bytes": 1000.0
            }}
        });
        let ok = results(vec![
            metric("boot.time_to_ready_ms", "rhizo", Some("qemu-microvm"), 14.9),
            metric("image.size_bytes", "rhizo", None, 1010.0),
        ]);
        assert!(regressions(&baseline, "ci", &ok).is_empty());

        let slow = results(vec![
            metric("boot.time_to_ready_ms", "rhizo", Some("qemu-microvm"), 15.1),
            metric("image.size_bytes", "rhizo", None, 1011.0),
            metric(
                "boot.time_to_ready_ms",
                "linux",
                Some("qemu-microvm"),
                999.0,
            ),
        ]);
        let found = regressions(&baseline, "ci", &slow);
        let keys: Vec<_> = found.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "boot.time_to_ready_ms/rhizo/qemu-microvm",
                "image.size_bytes"
            ]
        );
    }

    /// A count whose baseline is 0 (`accel.resume_prefill_tokens`) fails
    /// the gate at its first token.
    #[test]
    fn a_zero_baseline_gates_any_count() {
        let baseline = json!({
            "thresholds_pct": {"deterministic": 1, "timing": {"ci": 100}},
            "environments": {"ci": {"accel.resume_prefill_tokens": 0.0}}
        });
        let count = |n| {
            results(vec![metric(
                "accel.resume_prefill_tokens",
                "rhizo",
                None,
                n,
            )])
        };
        assert!(regressions(&baseline, "ci", &count(0.0)).is_empty());
        let found = regressions(&baseline, "ci", &count(1.0));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key, "accel.resume_prefill_tokens");
    }

    #[test]
    fn instruction_counts_have_their_own_threshold() {
        let baseline = json!({
            "thresholds_pct": {"deterministic": 1, "instructions": 2, "timing": {"ci": 100}},
            "environments": {"ci": {
                "cell.switch_insns/rhizo/qemu-microvm-icount": 1000.0,
                "cell.switch_ns/rhizo/qemu-microvm": 100.0
            }}
        });
        let within = results(vec![
            metric(
                "cell.switch_insns",
                "rhizo",
                Some("qemu-microvm-icount"),
                1019.0,
            ),
            metric("cell.switch_ns", "rhizo", Some("qemu-microvm"), 150.0),
        ]);
        assert!(regressions(&baseline, "ci", &within).is_empty());
        let worse = results(vec![metric(
            "cell.switch_insns",
            "rhizo",
            Some("qemu-microvm-icount"),
            1021.0,
        )]);
        let found = regressions(&baseline, "ci", &worse);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].allowed_pct, 2.0);
    }

    #[test]
    fn an_ungated_prefix_covers_its_metrics() {
        let baseline = json!({
            "thresholds_pct": {"timing": {"ci": 10}},
            "ungated": {"ci": ["breakdown."]},
            "environments": {"ci": {
                "breakdown.fork_touch.cow_us/rhizo/qemu-q35": 1.0,
                "breakdowns_us/rhizo/qemu-q35": 1.0
            }}
        });
        let r = results(vec![
            metric(
                "breakdown.fork_touch.cow_us",
                "rhizo",
                Some("qemu-q35"),
                9.0,
            ),
            metric("breakdowns_us", "rhizo", Some("qemu-q35"), 9.0),
        ]);
        let keys: Vec<_> = regressions(&baseline, "ci", &r)
            .into_iter()
            .map(|r| r.key)
            .collect();
        assert_eq!(keys, ["breakdowns_us/rhizo/qemu-q35"]);
    }

    #[test]
    fn higher_is_better_metrics_fail_when_they_drop() {
        let baseline = json!({
            "thresholds_pct": {"deterministic": 1, "timing": {"ci": 100}},
            "environments": {"ci": {
                "density.ops_per_s/rhizo/firecracker": 1000.0,
                "density.cells/rhizo/firecracker": 10000.0
            }}
        });
        let keys = |ops: f64, cells: f64| -> Vec<String> {
            let r = results(vec![
                metric("density.ops_per_s", "rhizo", Some("firecracker"), ops),
                metric("density.cells", "rhizo", Some("firecracker"), cells),
            ]);
            regressions(&baseline, "ci", &r)
                .into_iter()
                .map(|r| r.key)
                .collect()
        };
        assert!(keys(5000.0, 10000.0).is_empty(), "more is better");
        assert!(keys(501.0, 9901.0).is_empty(), "within the thresholds");
        assert_eq!(
            keys(499.0, 9899.0),
            [
                "density.ops_per_s/rhizo/firecracker",
                "density.cells/rhizo/firecracker"
            ]
        );
    }

    #[test]
    fn ungated_metrics_never_fail_the_gate() {
        let baseline = json!({
            "thresholds_pct": {"deterministic": 1, "timing": {"ci": 100}},
            "ungated": {"ci": ["boot.kernel_cycles"]},
            "environments": {"ci": {
                "boot.kernel_cycles/rhizo/qemu-q35": 100.0,
                "boot.time_to_ready_ms/rhizo/qemu-q35": 10.0
            }}
        });
        let r = results(vec![
            metric("boot.kernel_cycles", "rhizo", Some("qemu-q35"), 1000.0),
            metric("boot.time_to_ready_ms", "rhizo", Some("qemu-q35"), 20.5),
        ]);
        let keys: Vec<_> = regressions(&baseline, "ci", &r)
            .into_iter()
            .map(|r| r.key)
            .collect();
        assert_eq!(keys, ["boot.time_to_ready_ms/rhizo/qemu-q35"]);
        assert!(
            regressions(&baseline, "dedicated", &r).is_empty(),
            "no baseline there"
        );
    }

    #[test]
    fn results_round_trip_through_json() {
        let r = results(vec![metric(
            "boot.kernel_cycles",
            "rhizo",
            Some("firecracker"),
            5.0,
        )]);
        let back = Results::from_json(&r.to_json()).unwrap();
        assert_eq!(back.metrics, r.metrics);
        assert_eq!(
            back.runner, None,
            "results stored before runners were recorded"
        );

        let mut r = r;
        r.runner = Some(runner("AMD EPYC 7763 64-Core Processor"));
        let json = r.to_json();
        assert_eq!(json["runner"]["class"], "amd-epyc-7763-64-core-processor");
        assert_eq!(Results::from_json(&json).unwrap().runner, r.runner);
    }

    const CPUINFO_X86: &str = "processor\t: 0\nvendor_id\t: AuthenticAMD\ncpu family\t: 25\n\
        model\t\t: 1\nmodel name\t: AMD EPYC 7763 64-Core Processor\nstepping\t: 1\n\
        microcode\t: 0xffffffff\ncpu MHz\t\t: 3243.215\n\nprocessor\t: 1\nvendor_id\t: \
        AuthenticAMD\ncpu family\t: 25\nmodel\t\t: 1\nmodel name\t: AMD EPYC 7763 64-Core \
        Processor\nstepping\t: 1\n\nprocessor\t: 2\n\nprocessor\t: 3\n";

    fn runner(model_name: &str) -> Runner {
        Runner {
            model_name: model_name.into(),
            cores: 4,
            kvm: true,
            guest_pmu: Some(false),
            tsc_mhz: Some(2445.4),
            ..Runner::default()
        }
    }

    #[test]
    fn mem_latency_probe_visits_every_page_once() {
        let pages = 1000;
        let (buf, start) = chase_cycle(pages);
        let mut seen = vec![false; pages];
        let mut i = start;
        for _ in 0..pages {
            let page = i / 512;
            assert!(!seen[page], "page {page} visited twice");
            seen[page] = true;
            i = buf[i] as usize;
        }
        assert_eq!(i, start, "one cycle through every page");
        assert_eq!(
            chase_cycle(pages),
            chase_cycle(pages),
            "the same order every run"
        );
    }

    #[test]
    fn mem_latency_is_recorded_with_the_runner() {
        assert!(probe_latency_ns(256, 10_000, 3) > 0.0);
        let r = Runner {
            mem_latency_ns: Some(97.5),
            ..runner("Intel(R) Xeon(R) 6975P-C")
        };
        let back = Runner::from_json(&r.to_json());
        assert_eq!(back.mem_latency_ns, Some(97.5));
        assert_eq!(
            Runner::from_json(&json!({"model_name": "x"})).mem_latency_ns,
            None
        );
    }

    #[test]
    fn runner_identity_comes_from_cpuinfo() {
        let r = Runner::from_cpuinfo(CPUINFO_X86);
        assert_eq!(r.model_name, "AMD EPYC 7763 64-Core Processor");
        assert_eq!(
            (r.cpu_family.as_str(), r.model.as_str(), r.stepping.as_str()),
            ("25", "1", "1")
        );
        assert_eq!(r.microcode, "0xffffffff");
        assert_eq!(r.cores, 4);

        let arm = "processor\t: 0\nBogoMIPS\t: 2000.00\nCPU implementer\t: 0x41\nCPU part\t: \
                   0xd4f\n\nprocessor\t: 1\nCPU implementer\t: 0x41\n";
        let r = Runner::from_cpuinfo(arm);
        assert_eq!(r.model_name, "CPU implementer 0x41 part 0xd4f");
        assert_eq!(r.class(), "cpu-implementer-0x41-part-0xd4f");
        assert_eq!(r.cores, 2);
        assert_eq!(Runner::from_cpuinfo("").class(), "");
    }

    #[test]
    fn class_key_normalizes_the_model_name() {
        assert_eq!(
            class_key("Intel(R) Xeon(R) Platinum 8370C CPU @ 2.80GHz"),
            "intel-xeon-platinum-8370c-cpu-2-80ghz"
        );
        assert_eq!(
            class_key("  AMD EPYC 7763 64-Core Processor "),
            "amd-epyc-7763-64-core-processor"
        );
        assert_eq!(
            class_key("Intel(TM)  Xeon(r)\tProcessor"),
            "intel-xeon-processor"
        );
    }

    #[test]
    fn tsc_frequency_comes_from_the_kernel_log() {
        let detected = "[    0.000097] tsc: Detected 2100.000 MHz processor\n";
        assert_eq!(tsc_mhz(detected), Some(2100.0));
        let refined =
            format!("{detected}[    1.5] tsc: Refined TSC clocksource calibration: 2099.998 MHz\n");
        assert_eq!(tsc_mhz(&refined), Some(2099.998));
        assert_eq!(tsc_mhz("[    0.1] Linux version 6.8\n"), None);
    }

    #[test]
    fn guest_pmu_is_read_from_the_results() {
        let counted = [metric("cell.run_insns", "rhizo", Some("qemu-microvm"), 5.0)];
        let icount = [metric(
            "cell.run_insns",
            "rhizo",
            Some("qemu-microvm-icount"),
            5.0,
        )];
        let none = [("pmu/qemu-microvm".to_string(), "no counters".to_string())];
        assert_eq!(guest_pmu(&counted, &none), Some(true));
        assert_eq!(guest_pmu(&icount, &none), Some(false));
        assert_eq!(guest_pmu(&icount, &[]), None);
    }

    /// A default baseline measured on one class, and a slower class `z`
    /// with its own timings.
    fn classed_baseline() -> Value {
        json!({
            "thresholds_pct": {"deterministic": 1, "instructions": 2, "timing": {"ci": 100}},
            "environments": {"ci": {
                "cell.fork_with_files_us/rhizo/qemu-microvm": 0.4,
                "cell.run_us/rhizo/qemu-microvm": 7.0,
                "cell.run_insns/rhizo/qemu-microvm-icount": 1000.0,
                "image.size_bytes": 1000.0
            }},
            "classes": {"ci": {"z": {"cell.fork_with_files_us/rhizo/qemu-microvm": 0.66}}}
        })
    }

    fn run_on(class_model: Option<&str>, fork_with_files: f64) -> Results {
        let mut r = results(vec![
            metric(
                "cell.fork_with_files_us",
                "rhizo",
                Some("qemu-microvm"),
                fork_with_files,
            ),
            metric("cell.run_us", "rhizo", Some("qemu-microvm"), 7.0),
            metric(
                "cell.run_insns",
                "rhizo",
                Some("qemu-microvm-icount"),
                1021.0,
            ),
            metric("image.size_bytes", "rhizo", None, 1011.0),
        ]);
        r.runner = class_model.map(runner);
        r
    }

    /// A run of `chat.turn_us`, whose three boots read `boots`.
    fn chat_run(boots: [f64; 3]) -> Results {
        let mut m = metric("chat.turn_us", "rhizo", Some("cloud-hypervisor"), 0.0);
        m.median = summarize(&mut boots.clone()).0;
        m.unit = "us".into();
        m.boots = boots.to_vec();
        results(vec![m])
    }

    #[test]
    fn a_figure_with_two_levels_is_gated_on_its_lowest_boot() {
        let key = "chat.turn_us/rhizo/cloud-hypervisor";
        let baseline = json!({
            "thresholds_pct": {"timing": {"ci": 100}},
            "environments": {"ci": {key: 300.0}}
        });
        let red = |r: &Results| !regressions(&baseline, "ci", r).is_empty();
        // Two boots on the upper level do not fail the gate, but are told.
        let slow = chat_run([1690.0, 310.0, 1700.0]);
        assert!(!red(&slow));
        assert_eq!(
            boots_lines(&baseline, "ci", &slow),
            [
                format!("boots of {key}: 1690.0, 310.0, 1700.0 us (2 of 3 over 600.0)"),
                format!("most boots over the limit: {key}"),
            ]
        );
        assert_eq!(
            boots_lines(&baseline, "ci", &chat_run([310.0, 305.0, 1700.0])).len(),
            1
        );
        // On an unknown class, its limit: three times the slowest known.
        let mut classes = baseline.clone();
        classes["classes"] = json!({"ci": {"z": {key: 200.0}}});
        let mut unknown = chat_run([1690.0, 310.0, 1700.0]);
        unknown.runner = Some(runner("Y"));
        assert_eq!(
            boots_lines(&classes, "ci", &unknown)[0],
            format!("boots of {key}: 1690.0, 310.0, 1700.0 us (2 of 3 over 900.0)")
        );
        // A loss of 1 ms is in every boot.
        assert!(red(&chat_run([1310.0, 1305.0, 2700.0])));
        // The boots survive the results file, where the gate reads them.
        let read = Results::from_json(&slow.to_json()).unwrap();
        assert_eq!(read.metrics[0].gated(), 310.0);
        // Without boots (another metric, or older results): the median.
        assert_eq!(metric("cell.run_us", "rhizo", None, 7.0).gated(), 7.0);
    }

    #[test]
    fn a_metric_far_better_than_its_baseline_is_told() {
        let baseline = json!({
            "ungated": {"ci": ["lock."]},
            "environments": {"ci": {
                "cell.run_us/rhizo/a": 10.0,
                "cell.run_us/rhizo/b": 10.0,
                "cell.run_insns/rhizo/a-icount": 100.0,
                "volume.write_mib_s/rhizo/a": 10.0,
                "volume.write_mib_s/rhizo/b": 10.0,
                "lock.heap_waits/rhizo/a": 10.0,
                "density.busy_backed_bytes/rhizo/a": 0.0,
            }},
            "classes": {"ci": {"z": {"cell.run_us/rhizo/b": 6.0}}}
        });
        let mut run = results(vec![
            metric("cell.run_us", "rhizo", Some("a"), 4.9),
            metric("cell.run_us", "rhizo", Some("b"), 3.1),
            metric("cell.run_insns", "rhizo", Some("a-icount"), 9.0),
            metric("volume.write_mib_s", "rhizo", Some("a"), 21.0),
            metric("volume.write_mib_s", "rhizo", Some("b"), 4.0),
            metric("lock.heap_waits", "rhizo", Some("a"), 1.0),
            metric("density.busy_backed_bytes", "rhizo", Some("a"), -9216.0),
        ]);
        let told = |r: &Results| -> Vec<String> {
            let lines = far_better_lines(&baseline, "ci", r);
            let key = |l: &String| l.split(' ').nth(3).unwrap().to_string();
            lines.iter().map(key).collect()
        };
        // Against the class's own value where it has one; never an ungated
        // metric, nor one whose baseline is 0 already.
        run.runner = Some(runner("Z"));
        let counted = "cell.run_insns/rhizo/a-icount";
        assert_eq!(
            told(&run),
            ["cell.run_us/rhizo/a", counted, "volume.write_mib_s/rhizo/a"]
        );
        // An unknown class may just be fast: counts only.
        run.runner = Some(runner("Y"));
        assert_eq!(told(&run), [counted]);
    }

    #[test]
    fn a_runner_class_gates_timings_against_its_own_baselines() {
        let baseline = classed_baseline();
        let keys = |r: &Results| -> Vec<String> {
            regressions(&baseline, "ci", r)
                .into_iter()
                .map(|r| r.key)
                .collect()
        };
        // 0.9 µs is +125 % on the default (0.4) but +36 % on class z (0.66);
        // the instruction count and the image size are compared with the
        // default whatever the class.
        let on_z = run_on(Some("Z"), 0.9);
        assert_eq!(
            Comparison::of(&baseline, "ci", &on_z),
            Comparison::Class("z".into())
        );
        assert_eq!(
            keys(&on_z),
            [
                "cell.run_insns/rhizo/qemu-microvm-icount",
                "image.size_bytes"
            ]
        );
        // Class z's baselines still catch a doubling on class z.
        assert_eq!(
            keys(&run_on(Some("Z"), 1.4)),
            [
                "cell.fork_with_files_us/rhizo/qemu-microvm",
                "cell.run_insns/rhizo/qemu-microvm-icount",
                "image.size_bytes"
            ]
        );
    }

    #[test]
    fn an_unknown_runner_class_records_timings_without_gating_them() {
        let baseline = classed_baseline();
        for (model, note) in [
            (
                Some("AMD EPYC 9V74 80-Core Processor"),
                "unknown runner class: AMD EPYC 9V74 80-Core Processor; timings checked \
                 against 3 times the slowest known class",
            ),
            (
                None,
                "unknown runner class: not recorded; timings checked against 3 times the \
                 slowest known class",
            ),
        ] {
            // 0.9 µs is +125 % on the default: no failure on an unknown
            // class, while the instruction count and the image size still
            // gate against the default.
            let run = run_on(model, 0.9);
            let comparison = Comparison::of(&baseline, "ci", &run);
            assert_eq!(comparison.note(), note);
            let keys: Vec<String> = regressions(&baseline, "ci", &run)
                .into_iter()
                .map(|r| r.key)
                .collect();
            assert_eq!(
                keys,
                [
                    "cell.run_insns/rhizo/qemu-microvm-icount",
                    "image.size_bytes"
                ]
            );
            assert!(group_regressions(&baseline, "ci", &run).is_empty());
            // A metric the baseline has still has to be there.
            let mut short = run_on(model, 0.9);
            short.metrics.retain(|m| m.name != "cell.run_us");
            assert_eq!(
                missing(&baseline, "ci", &short),
                ["cell.run_us/rhizo/qemu-microvm"]
            );
        }
        // An environment with no classes at all gates timings against its
        // default, as before.
        let mut plain = classed_baseline();
        plain.as_object_mut().unwrap().remove("classes");
        let run = run_on(Some("Z"), 0.9);
        assert_eq!(Comparison::of(&plain, "ci", &run), Comparison::Default);
        assert_eq!(
            regressions(&plain, "ci", &run).len(),
            3,
            "fork with files, the instruction count and the image size"
        );
    }

    /// Class `z` of [`classed_baseline`] with `cell.fork_us` on three VMMs
    /// and a 6 % gate on it.
    fn gated_baseline() -> Value {
        let mut baseline = classed_baseline();
        for vmm in VMMS3 {
            baseline["environments"]["ci"][format!("cell.fork_us/rhizo/{vmm}")] = json!(10.0);
            baseline["classes"]["ci"]["z"][format!("cell.fork_us/rhizo/{vmm}")] = json!(20.0);
        }
        baseline["class_gates"] = json!({"ci": {"z": {"cell.fork_us": 6}}});
        baseline
    }

    const VMMS3: [&str; 3] = ["qemu-microvm", "firecracker", "cloud-hypervisor"];

    fn forks_on_z(fork: [f64; 3]) -> Results {
        let mut run = run_on(Some("Z"), 0.66);
        for (vmm, value) in VMMS3.iter().zip(fork) {
            run.metrics
                .push(metric("cell.fork_us", "rhizo", Some(vmm), value));
        }
        run
    }

    /// Change `gate-unknown-classes`: an unknown class is checked
    /// against the slowest known class (`z`'s 20 here, not the default's
    /// 10), over its VMMs together, at three times.
    #[test]
    fn an_unknown_class_fails_only_far_beyond_the_slowest_known_one() {
        let baseline = gated_baseline();
        let on = |fork: [f64; 3]| {
            let mut run = forks_on_z(fork);
            run.runner = Some(runner("Y"));
            run
        };
        let runs_known = forks_on_z([100.0, 100.0, 100.0]);
        assert!(unknown_class_regressions(&baseline, "ci", &runs_known).is_empty());
        // Twice the default and the slowest class's on one VMM: a class's
        // own speed.
        assert!(unknown_class_regressions(&baseline, "ci", &on([20.0, 20.0, 120.0])).is_empty());
        let slow = on([65.0, 60.0, 62.0]);
        let found = unknown_class_regressions(&baseline, "ci", &slow);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].name, "cell.fork_us");
        assert_eq!(found[0].allowed_pct, 200.0);
        assert!(found[0].worse_pct > 200.0);
        // An ungated name is never checked.
        let mut ungated = baseline.clone();
        ungated["ungated"] = json!({"ci": ["cell.fork_us"]});
        assert!(unknown_class_regressions(&ungated, "ci", &slow).is_empty());
        // Nor is a known class or an environment with no classes.
        let mut plain = baseline;
        plain.as_object_mut().unwrap().remove("classes");
        assert!(unknown_class_regressions(&plain, "ci", &slow).is_empty());
    }

    /// Change `unknown-key-factor`: one VMM far slower than the slowest
    /// known class fails by its key, though the mean over the VMMs passes.
    #[test]
    fn an_unknown_class_fails_on_one_vmm_far_beyond_the_slowest_known_one() {
        let baseline = gated_baseline();
        let mut run = forks_on_z([20.0, 20.0, 260.0]);
        run.runner = Some(runner("Y"));
        let found = unknown_class_regressions(&baseline, "ci", &run);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].name, "cell.fork_us/rhizo/cloud-hypervisor");
        assert_eq!(found[0].allowed_pct, 500.0);
        assert!((found[0].worse_pct - 1200.0).abs() < 1e-9);
        // Six times on one VMM is within it.
        let mut run = forks_on_z([20.0, 20.0, 120.0]);
        run.runner = Some(runner("Y"));
        assert!(unknown_class_regressions(&baseline, "ci", &run).is_empty());
    }

    #[test]
    fn a_class_gate_catches_a_regression_on_every_vmm() {
        let baseline = gated_baseline();
        assert!(invalid_class_entries(&baseline, "ci").is_empty());
        assert!(group_regressions(&baseline, "ci", &forks_on_z([20.0, 20.0, 20.0])).is_empty());
        // 10 % slower on every VMM: within the 100 % per-key threshold,
        // over the class's 6 % gate.
        let slow = forks_on_z([22.0, 22.0, 22.0]);
        let found = group_regressions(&baseline, "ci", &slow);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            (found[0].name.as_str(), found[0].class.as_str()),
            ("cell.fork_us", "z")
        );
        assert!((found[0].worse_pct - 10.0).abs() < 1e-9);
        assert_eq!(found[0].allowed_pct, 6.0);
        assert!(
            regressions(&baseline, "ci", &slow)
                .iter()
                .all(|r| !r.key.starts_with("cell.fork_us"))
        );
        // 10 % on one VMM alone is 3.2 % over the three.
        assert!(group_regressions(&baseline, "ci", &forks_on_z([22.0, 20.0, 20.0])).is_empty());
        // Ungated names stay ungated; an unknown class has no gate.
        let mut ungated = gated_baseline();
        ungated["ungated"] = json!({"ci": ["cell."]});
        assert!(group_regressions(&ungated, "ci", &slow).is_empty());
        let mut elsewhere = slow;
        elsewhere.runner = Some(runner("Y"));
        assert!(group_regressions(&baseline, "ci", &elsewhere).is_empty());
    }

    #[test]
    fn a_class_gate_on_higher_is_better_inverts_the_ratio() {
        let mut baseline = classed_baseline();
        baseline["environments"]["ci"]["density.ops_per_s/rhizo/qemu-microvm"] = json!(100.0);
        baseline["classes"]["ci"]["z"]["density.ops_per_s/rhizo/qemu-microvm"] = json!(100.0);
        baseline["class_gates"] = json!({"ci": {"z": {"density.ops_per_s": 6}}});
        let with = |ops: f64| {
            let mut run = run_on(Some("Z"), 0.66);
            run.metrics.push(metric(
                "density.ops_per_s",
                "rhizo",
                Some("qemu-microvm"),
                ops,
            ));
            group_regressions(&baseline, "ci", &run).len()
        };
        assert_eq!(with(120.0), 0);
        assert_eq!(with(90.0), 1);
    }

    #[test]
    fn a_class_gate_must_be_a_narrower_timing_gate_of_the_class() {
        let mut baseline = gated_baseline();
        baseline["class_gates"]["ci"]["z"] = json!({
            "cell.fork_us": 150,
            "cell.run_us": 5,
            "cell.fork_with_files_us": "tight"
        });
        assert_eq!(
            invalid_class_entries(&baseline, "ci"),
            [
                "z: gate cell.fork_us is not a percentage below 100",
                "z: gate cell.fork_with_files_us is not a percentage below 100",
                "z: gate cell.run_us has no timing of the class",
            ]
        );
    }

    #[test]
    fn learn_class_takes_medians_and_twice_the_spread() {
        let mut baseline = gated_baseline();
        let fork = [20.0, 21.0, 20.0, 19.0, 20.5];
        let runs: Vec<Results> = fork.iter().map(|&f| forks_on_z([f, f, f])).collect();
        learn_class(&mut baseline, "ci", "z", &runs).unwrap();
        let z = &baseline["classes"]["ci"]["z"];
        assert_eq!(z["cell.fork_us/rhizo/firecracker"], 20.0);
        assert_eq!(z["cell.fork_with_files_us/rhizo/qemu-microvm"], 0.66);
        assert_eq!(z["cell.run_us/rhizo/qemu-microvm"], 7.0);
        assert!(z.get("cell.run_insns/rhizo/qemu-microvm-icount").is_none());
        // 21 / 19 is a spread of 10.5 %: a 22 % gate. The others never
        // moved: the 5 % floor.
        assert_eq!(
            baseline["class_gates"]["ci"]["z"],
            json!({"cell.fork_us": 22.0, "cell.fork_with_files_us": 5.0, "cell.run_us": 5.0})
        );
        assert!(invalid_class_entries(&baseline, "ci").is_empty());
        // A spread that would allow the environment's own threshold is
        // left to it.
        let wild: Vec<Results> = [10.0, 40.0, 20.0, 20.0, 20.0]
            .iter()
            .map(|&f| forks_on_z([f, f, f]))
            .collect();
        learn_class(&mut baseline, "ci", "z", &wild).unwrap();
        assert_eq!(
            baseline["classes"]["ci"]["z"]["cell.fork_us/rhizo/firecracker"],
            20.0
        );
        assert!(
            baseline["class_gates"]["ci"]["z"]
                .get("cell.fork_us")
                .is_none()
        );
        // A run more than 100 % over the median of 20: the class leaves
        // that timing to the default.
        let wilder: Vec<Results> = [10.0, 41.0, 20.0, 20.0, 20.0]
            .iter()
            .map(|&f| forks_on_z([f, f, f]))
            .collect();
        learn_class(&mut baseline, "ci", "z", &wilder).unwrap();
        assert!(
            baseline["classes"]["ci"]["z"]
                .get("cell.fork_us/rhizo/firecracker")
                .is_none()
        );
    }

    #[test]
    fn learn_class_refuses_few_runs_or_another_class() {
        let mut baseline = gated_baseline();
        let before = baseline.clone();
        let runs: Vec<Results> = (0..5).map(|_| forks_on_z([20.0; 3])).collect();
        assert!(learn_class(&mut baseline, "ci", "z", &runs[..4]).is_err());
        let mut mixed: Vec<Results> = (0..5).map(|_| forks_on_z([20.0; 3])).collect();
        mixed[2].runner = Some(runner("Y"));
        assert!(
            learn_class(&mut baseline, "ci", "z", &mixed)
                .unwrap_err()
                .contains("runner class `y`, not `z`")
        );
        assert_eq!(baseline, before);
    }

    #[test]
    fn a_class_only_re_values_default_timings() {
        assert!(invalid_class_entries(&classed_baseline(), "ci").is_empty());
        let mut baseline = classed_baseline();
        baseline["classes"]["ci"]["z"] = json!({
            "cell.run_insns/rhizo/qemu-microvm-icount": 5000.0,
            "image.size_bytes": 5000.0,
            "cell.new_us/rhizo/qemu-microvm": 1.0,
            "cell.run_us/rhizo/qemu-microvm": "slow"
        });
        assert_eq!(
            invalid_class_entries(&baseline, "ci"),
            [
                "z: cell.new_us/rhizo/qemu-microvm has no default baseline",
                "z: cell.run_insns/rhizo/qemu-microvm-icount is not a timing",
                "z: cell.run_us/rhizo/qemu-microvm is not a number",
                "z: image.size_bytes is not a timing",
            ]
        );
        // Whatever a class holds, the gate reads timings only from it.
        let values = stored_values(&baseline, "ci", &run_on(Some("Z"), 0.9));
        assert_eq!(values["cell.run_insns/rhizo/qemu-microvm-icount"], 1000.0);
        assert_eq!(values["image.size_bytes"], 1000.0);
        assert!(!values.contains_key("cell.new_us/rhizo/qemu-microvm"));
    }

    #[test]
    fn a_new_class_is_created_once_from_a_run_on_it() {
        let mut baseline = classed_baseline();
        let run = run_on(Some("Intel(R) Xeon(R) Platinum 8370C CPU @ 2.80GHz"), 0.39);
        let class = "intel-xeon-platinum-8370c-cpu-2-80ghz";
        assert!(
            add_class(&mut baseline, "ci", "z", &run)
                .unwrap_err()
                .contains("measured on runner class `intel-xeon-platinum-8370c-cpu-2-80ghz`")
        );
        add_class(&mut baseline, "ci", class, &run).unwrap();
        assert_eq!(
            baseline["classes"]["ci"][class],
            json!({
                "cell.fork_with_files_us/rhizo/qemu-microvm": 0.39,
                "cell.run_us/rhizo/qemu-microvm": 7.0
            }),
            "timings only, and only those the default has"
        );
        assert!(
            add_class(&mut baseline, "ci", class, &run)
                .unwrap_err()
                .contains("already has baselines"),
            "an existing class is never changed by a run"
        );
        let mut empty = json!({"environments": {"ci": {}}});
        assert!(add_class(&mut empty, "ci", class, &run).is_err());
        assert!(add_class(&mut classed_baseline(), "ci", "", &run_on(None, 0.4)).is_err());
    }

    #[test]
    fn architectures_table_needs_aarch64_and_shows_both() {
        let x86 = metric(
            "cell.run_insns",
            "rhizo",
            Some("qemu-microvm-icount"),
            120456.0,
        );
        let r = results(vec![x86.clone()]);
        assert_eq!(architectures_table(&r), "", "no AArch64 figures");
        let r = results(vec![
            metric("boot.time_to_ready_ms", "rhizo", Some("firecracker"), 4.2),
            x86,
            metric(
                "cell.run_insns",
                "rhizo",
                Some("qemu-virt-icount"),
                123233.0,
            ),
            metric("cell.fork_insns", "rhizo", Some("qemu-virt-icount"), 7424.0),
        ]);
        let s = architectures_table(&r);
        assert!(
            s.contains("| Run `hello` from start to exit | 120,456 | 123,233 |"),
            "{s}"
        );
        assert!(
            s.contains("| Fork a cell holding 50 MiB | — | 7,424 |"),
            "{s}"
        );
        assert!(
            !s.contains("system call"),
            "a row AArch64 lacks is left out"
        );
        assert!(readme_section(&r).contains("### Both architectures"));
    }

    #[test]
    fn results_of_both_architectures_merge() {
        let mut x86 = results(vec![
            metric("image.size_bytes", "rhizo", None, 1.0),
            metric("cell.run_insns", "rhizo", Some("qemu-microvm-icount"), 2.0),
        ]);
        let arm = results(vec![metric(
            "cell.run_insns",
            "rhizo",
            Some("qemu-virt-icount"),
            3.0,
        )]);
        x86.merge(arm).unwrap();
        assert_eq!(x86.metrics.len(), 3);
        assert_eq!(x86.environment, "ci", "the first run's label stays");
        let twice = results(vec![metric("image.size_bytes", "rhizo", None, 4.0)]);
        let err = x86.merge(twice).unwrap_err();
        assert!(err.contains("image.size_bytes"), "{err}");
    }

    #[test]
    fn readme_section_has_chart_table_and_environment() {
        let r = results(vec![
            metric("boot.time_to_ready_ms", "rhizo", Some("firecracker"), 4.2),
            metric("boot.time_to_ready_ms", "linux", Some("firecracker"), 130.0),
            metric("boot.time_to_ready_ms", "rhizo", Some("qemu-microvm"), 40.0),
        ]);
        let s = readme_section(&r);
        assert!(s.contains("srcset=\"bench/boot-time-dark.svg\""));
        assert!(s.contains(
            "<img src=\"bench/boot-time.svg\" alt=\"Boot time: Rhizo vs a reference Linux guest\">"
        ));
        assert!(s.contains("| Firecracker | 4.2 | 4.2 | 130.0 | 130.0 | 5 |"));
        assert!(s.contains("| QEMU microvm | 40.0 | 40.0 | — | — | 5 |"));
        assert!(s.contains("Environment: `ci`, KVM: yes, measured 2026-11-19"));
    }

    #[test]
    fn chart_has_two_colors_legend_values_and_speedup() {
        let r = results(vec![
            metric("boot.time_to_ready_ms", "rhizo", Some("firecracker"), 4.0),
            metric("boot.time_to_ready_ms", "linux", Some("firecracker"), 120.0),
            metric("boot.time_to_ready_ms", "rhizo", Some("qemu-microvm"), 40.0),
        ]);
        let svg = chart_svg(&r, false);
        assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"));
        assert!(svg.contains("#2563eb") && svg.contains("#f97316"));
        assert!(svg.contains(">Rhizo</text>") && svg.contains(">Linux (reference guest)</text>"));
        assert!(svg.contains(">4.0 ms</text>") && svg.contains(">120.0 ms</text>"));
        assert!(svg.contains(">30× faster</text>"));
        assert!(
            svg.contains("not measured"),
            "missing Linux on microvm is labelled"
        );
        // One label per VMM row, never squeezed under the bars.
        assert_eq!(
            svg.matches("text-anchor=\"end\" font-weight=\"600\">")
                .count(),
            2
        );
    }

    #[test]
    fn readme_markers_are_required_and_content_replaced() {
        let text = "a\n<!-- bench:start -->\nold\n<!-- bench:end -->\nb";
        assert_eq!(
            replace_section(text, "new\n").unwrap(),
            "a\n<!-- bench:start -->\nnew\n<!-- bench:end -->\nb"
        );
        assert!(replace_section("no markers", "x").is_err());
    }

    #[test]
    fn page_table_frames_are_parsed() {
        assert_eq!(
            parse_pt_frames("x\nmemory: 126 MiB usable, 126 MiB free, 5 page-table frames\n"),
            Some(5)
        );
        assert_eq!(parse_pt_frames("memory: 126 MiB usable"), None);
    }

    #[test]
    fn options_parse() {
        let args: Vec<String> = ["--runs", "5", "--vmm", "q35,fc", "--env", "ci", "--check"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let o = Options::parse(&args).unwrap();
        assert_eq!(o.runs, 5);
        assert_eq!(o.vmms, vec![Vmm::QemuQ35, Vmm::Firecracker]);
        assert!(o.check && o.env == "ci");
        assert!(!o.icount_only && o.from.is_empty());
        let args: Vec<String> = ["--icount-only", "--from", "a.json", "--from", "b.json"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let o = Options::parse(&args).unwrap();
        assert!(o.icount_only);
        assert_eq!(o.from, [PathBuf::from("a.json"), PathBuf::from("b.json")]);
        assert!(Options::parse(&["--runs".to_string(), "0".to_string()]).is_err());
        let args: Vec<String> = [
            "--workload",
            "server",
            "--soak",
            "--cells",
            "500",
            "--llm-delay-ms",
            "250",
            "--cpus",
            "4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let o = Options::parse(&args).unwrap();
        assert_eq!(o.workload, Some(Only::Server));
        assert!(o.soak);
        assert_eq!((o.cells, o.llm_delay_ms, o.cpus), (500, 250, 4));
        assert_eq!(Options::default().cpus, 1);
        let class: Vec<String> = ["--env", "ci", "--update-baseline", "--class", "z"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(Options::parse(&class).unwrap().class.as_deref(), Some("z"));
        let control = ["--workload".to_string(), "control".to_string()];
        assert_eq!(
            Options::parse(&control).unwrap().workload,
            Some(Only::Control)
        );
        for bad in [
            &["--workload", "phone"][..],
            &["--cells", "0"],
            &["--cpus", "0"],
            &["--cpus", "5"],
            &["--cpus", "4", "--check"],
            &["--class", "z"],
            &["--class", "z", "--check"],
        ] {
            let bad: Vec<String> = bad.iter().map(|s| s.to_string()).collect();
            assert!(Options::parse(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_cells_run_once_gates_nothing() {
        let parse = |line: &str| {
            let args: Vec<String> = line.split(' ').map(String::from).collect();
            Options::parse(&args)
        };
        let o = parse("--cells-only --vmm qemu-microvm").expect("valid");
        assert!(o.cells_only && o.runs == 1);
        assert!(parse("--cells-only --check").is_err());
        assert!(parse("--cells-only --update-baseline").is_err());
    }

    #[test]
    fn workload_line_is_parsed() {
        assert_eq!(
            parse_workload_line("x\nrhizo-workload cold_ns=900 warm_ns=30\n"),
            Some((900, 30))
        );
    }

    #[test]
    fn comparison_table_shows_python_when_measured() {
        let mut m = metric(
            "workload.python_cold_us",
            "rhizo",
            Some("firecracker"),
            3600.0,
        );
        m.unit = "us".into();
        let mut w = metric(
            "workload.python_warm_us",
            "rhizo",
            Some("firecracker"),
            540.0,
        );
        w.unit = "us".into();
        let mut run = metric("cell.run_us", "rhizo", Some("firecracker"), 7.2);
        run.unit = "us".into();
        let t = comparison_table(&results(vec![run.clone(), m, w]));
        assert!(t.contains(
            "| Cold, from its executable (interpreter start, imports, warm-up) | 3.60 ms |"
        ));
        assert!(t.contains("| 540.0 µs (6.7× faster) |"), "{t}");
        assert!(!comparison_table(&results(vec![run])).contains("A real interpreter"));
    }

    #[test]
    fn comparison_table_shows_cpython_next_to_linux() {
        let us = |name: &str, guest: &str, v: f64| {
            let mut m = metric(name, guest, Some("firecracker"), v);
            m.unit = "us".into();
            m
        };
        let run = us("cell.run_us", "rhizo", 7.2);
        let t = comparison_table(&results(vec![
            run.clone(),
            us("workload.cpython_cold_us", "rhizo", 30000.0),
            us("workload.cpython_warm_us", "rhizo", 1500.0),
            us("workload.cpython_cold_us", "linux-process", 40000.0),
            us("workload.cpython_warm_us", "linux-process", 3000.0),
        ]));
        assert!(t.contains("### A real interpreter"), "{t}");
        assert!(t.contains("| Cold, from its executable (interpreter start, imports, warm-up) | 30.00 ms | 40.00 ms |"), "{t}");
        assert!(t.contains("| 1.50 ms (20.0× faster) | 3.00 ms |"), "{t}");
        assert!(!t.contains("MicroPython"));
        let only_cell = comparison_table(&results(vec![
            run,
            us("workload.cpython_cold_us", "rhizo", 30000.0),
            us("workload.cpython_warm_us", "rhizo", 1500.0),
        ]));
        assert!(only_cell.contains("| 30.00 ms | — |"), "{only_cell}");
    }

    #[test]
    fn comparison_table_shows_numpy_and_node() {
        let us = |name: &str, guest: &str, v: f64| {
            let mut m = metric(name, guest, Some("firecracker"), v);
            m.unit = "us".into();
            m
        };
        let run = us("cell.run_us", "rhizo", 7.2);
        let t = comparison_table(&results(vec![
            run.clone(),
            us("workload.numpy_cold_us", "rhizo", 70000.0),
            us("workload.numpy_warm_us", "rhizo", 14000.0),
            us("workload.numpy_cold_us", "linux-process", 60000.0),
            us("workload.numpy_warm_us", "linux-process", 16000.0),
            us("workload.node_cold_us", "rhizo", 36000.0),
            us("workload.node_warm_us", "rhizo", 4500.0),
            us("workload.node_cold_us", "linux-process", 32000.0),
        ]));
        assert!(t.contains("### A real interpreter"), "{t}");
        assert!(
            t.contains("`import numpy`, compute) | 70.00 ms | 60.00 ms |"),
            "{t}"
        );
        assert!(t.contains("| 14.00 ms (5.0× faster) | 16.00 ms |"), "{t}");
        assert!(
            t.contains("V8 start-up, warm-up) | 36.00 ms | 32.00 ms |"),
            "{t}"
        );
        assert!(t.contains("| 4.50 ms (8.0× faster) | — |"), "{t}");
        assert!(!comparison_table(&results(vec![run])).contains("numpy"));
    }

    #[test]
    fn node_line_is_parsed() {
        assert_eq!(
            parse_node_line("rhizo-ready\nrhizo-node cold_ns=90000000 warm_ns=4000000\n"),
            Some((90_000_000, 4_000_000))
        );
        assert_eq!(parse_node_line("rhizo-node not packed\n"), None);
        let jit =
            "rhizo-node cold_ns=9 warm_ns=4\nrhizo-node-jit cold_ns=60000 warm_ns=3000 flips=812\n";
        assert_eq!(
            parse_node_jit_line(jit),
            vec![
                ("workload.node_jit_cold_us", "us", 60.0),
                ("workload.node_jit_warm_us", "us", 3.0),
                ("workload.node_jit_flips", "flips", 812.0),
            ]
        );
        assert_eq!(parse_node_line(jit), Some((9, 4)), "the jitless line");
        assert!(parse_node_jit_line("rhizo-node cold_ns=9 warm_ns=4\n").is_empty());
    }

    #[test]
    fn python_line_is_parsed() {
        assert_eq!(
            parse_python_line("rhizo-python cold_ns=900000 warm_ns=40000\n"),
            Some((900_000, 40_000))
        );
        assert_eq!(parse_python_line("no python here"), None);
    }

    #[test]
    fn agent_line_is_parsed() {
        let out = "rhizo-cpython cold_ns=1 warm_ns=2\n\
                   rhizo-agent turn_ns=900000 model_ns=300000 suspend_resume_ns=400000 fork_ns=700000\n";
        assert_eq!(
            parse_agent_line(out),
            Some(Ok([900_000, 300_000, 400_000, 700_000]))
        );
        assert_eq!(
            parse_agent_line("rhizo-agent skipped: CPython not built\n"),
            Some(Err("CPython not built".into()))
        );
        assert_eq!(parse_agent_line("rhizo-cpython cold_ns=1 warm_ns=2"), None);
    }

    #[test]
    fn cpython_line_is_parsed() {
        let out =
            "rhizo-python cold_ns=1 warm_ns=2\nrhizo-cpython cold_ns=30000000 warm_ns=900000\n";
        assert_eq!(parse_cpython_line(out), Some((30_000_000, 900_000)));
        assert_eq!(parse_cpython_line("rhizo-python cold_ns=1 warm_ns=2"), None);
    }

    #[test]
    fn save_line_is_parsed() {
        let out = "rhizo-save diff_ns=1 diff_bytes=2 track_fault_ns=3\n\
                   rhizo-save-steps step_ns=61000 beside_ns=70000 sum_ns=900000 pages=9 bytes=9\n";
        assert_eq!(parse_save_line(out), Some([61_000, 70_000, 900_000]));
        assert_eq!(
            parse_save_line("rhizo-save-steps step_ns=1 beside_ns=2"),
            None
        );
    }

    #[test]
    fn dynamic_line_is_parsed() {
        let out =
            "rhizo-cpython cold_ns=1 warm_ns=2\nrhizo-dynamic run_ns=812000 template_ns=95000\n";
        assert_eq!(parse_dynamic_line(out), Some((812_000, 95_000)));
        assert_eq!(parse_dynamic_line("rhizo-dynamic run_ns=1"), None);
    }

    #[test]
    fn numpy_line_is_parsed() {
        let out =
            "rhizo-cpython cold_ns=1 warm_ns=2\nrhizo-numpy cold_ns=90000000 warm_ns=400000\n";
        assert_eq!(parse_numpy_line(out), Some((90_000_000, 400_000)));
        assert_eq!(parse_numpy_line("rhizo-numpy cold_ns=1"), None);
        assert_eq!(parse_numpy_line("rhizo-numpyx cold_ns=1 warm_ns=2"), None);
    }

    #[test]
    fn modules_line_is_parsed() {
        let out = "rhizo-numpy cold_ns=1 warm_ns=2\nrhizo-modules add_python_ns=1500 \
                   add_numpy_ns=2500 extra_bytes=40960 file_bytes=7 full_file_bytes=9\n";
        let names: Vec<_> = parse_modules_line(out)
            .into_iter()
            .map(|(name, _, value)| (name, value))
            .collect();
        assert_eq!(
            names,
            [
                ("module.add_us", 1.5),
                ("module.add_numpy_us", 2.5),
                ("module.extra_bytes", 40960.0),
                ("module.file_bytes", 7.0),
                ("module.full_file_bytes", 9.0),
            ]
        );
        assert!(parse_modules_line("rhizo-modules add_python_ns=1").is_empty());
    }

    #[test]
    fn busy_backed_bytes_is_the_growth_between_the_marks() {
        let mark = |name: &str, pss| crate::vmm::Mark {
            name: name.into(),
            at: std::time::Duration::ZERO,
            cpu_ns: None,
            pss_bytes: Some(pss),
        };
        let marks = [mark("busy-before", 60 << 20), mark("busy-after", 64 << 20)];
        assert_eq!(busy_backed_bytes(&marks), Some(4 << 20));
        assert_eq!(busy_backed_bytes(&marks[..1]), None, "a mark missing");
    }

    #[test]
    fn returned_bytes_is_the_drop_between_the_marks() {
        let mark = |name: &str, pss| crate::vmm::Mark {
            name: name.into(),
            at: std::time::Duration::ZERO,
            cpu_ns: None,
            pss_bytes: Some(pss),
        };
        let marks = [
            mark("returned-live", 90 << 20),
            mark("returned-after", 60 << 20),
        ];
        let line = "rhizo-returned touched_bytes=31457280\n";
        assert_eq!(returned_bytes(line, &marks), Some(30 << 20));
        assert_eq!(returned_bytes("", &marks), None, "no balloon: no line");
        assert_eq!(returned_bytes(line, &marks[..1]), None, "a mark missing");
        assert!(!returned_note(30 << 20, 31 << 20).contains("more than"));
        assert!(returned_note(32 << 20, 31 << 20).contains("more than they took"));
    }

    #[test]
    fn density_line_is_parsed() {
        assert_eq!(
            parse_density_line("rhizo-density idle_bytes=20480 suspended_bytes=40000\n"),
            Some((20_480, 40_000))
        );
        assert_eq!(parse_density_line("rhizo-density idle_bytes=1\n"), None);
    }

    #[test]
    fn files_line_is_parsed() {
        assert_eq!(
            parse_files_line("rhizo-files write_read_ns=120000 fork_ns=1500\n"),
            Some((120_000, 1500))
        );
        assert_eq!(parse_files_line("rhizo-files write_read_ns=1\n"), None);
    }

    #[test]
    fn wire_line_is_parsed() {
        assert_eq!(
            parse_wire_line("rhizo-wire tcp_rtt_ns=52000\n"),
            Some(Ok((52_000, None, None)))
        );
        assert_eq!(
            parse_wire_line("rhizo-wire tcp_rtt_ns=52000 tcp_rtt_rules_ns=52100\n"),
            Some(Ok((52_000, Some(52_100), None)))
        );
        assert_eq!(
            parse_wire_line(
                "rhizo-wire tcp_rtt_ns=52000 tcp_rtt_rules_ns=52100 tcp_rtt_budget_ns=52200\n"
            ),
            Some(Ok((52_000, Some(52_100), Some(52_200))))
        );
        assert_eq!(
            parse_wire_line("rhizo-wire skipped: no card\n"),
            Some(Err("no card".into()))
        );
        assert_eq!(parse_wire_line("nothing\n"), None);
    }

    #[test]
    fn accel_line_is_parsed() {
        assert_eq!(
            parse_accel_line("rhizo-accel session_open_ns=90000 token_rtt_ns=45000\n"),
            Some(Ok((90_000, 45_000)))
        );
        assert_eq!(
            parse_accel_line("rhizo-accel skipped: no accelerator broker on this VMM\n"),
            Some(Err("no accelerator broker on this VMM".into()))
        );
        assert_eq!(parse_accel_line("rhizo-accel session_open_ns=1\n"), None);
        assert_eq!(parse_accel_line("nothing\n"), None);
    }

    #[test]
    fn accel_kv_line_is_parsed() {
        assert_eq!(
            parse_accel_kv_line(
                "rhizo-accel-kv fork_ns=900 prefilled=0 restore_ns=2000 kv_bytes=131072\n"
            ),
            Some(Ok(AccelKv {
                fork_ns: 900,
                prefilled: 0,
                restore_ns: 2000,
                kv_bytes: 131_072
            }))
        );
        assert_eq!(
            parse_accel_kv_line("rhizo-accel-kv skipped: no broker\n"),
            Some(Err("no broker".into()))
        );
        assert_eq!(parse_accel_kv_line("rhizo-accel-kv fork_ns=1\n"), None);
        assert_eq!(
            parse_accel_kv_line("rhizo-accel-api cache_writes=1\n"),
            None
        );
    }

    #[test]
    fn shared_kv_line_is_parsed() {
        assert_eq!(
            parse_shared_line("rhizo-accel-shared kv_shared_bytes=167936 copies_bytes=1679360\n"),
            Some(Ok((167_936, 1_679_360)))
        );
        assert_eq!(
            parse_shared_line("rhizo-accel-shared skipped: no broker\n"),
            Some(Err("no broker".into()))
        );
        assert_eq!(
            parse_shared_line("rhizo-accel-shared kv_shared_bytes=1\n"),
            None
        );
        assert_eq!(parse_shared_line("rhizo-accel-api cache_writes=1\n"), None);
    }

    #[test]
    fn api_line_is_parsed() {
        assert_eq!(
            parse_api_line("rhizo-accel-api cache_writes=1\n"),
            Some(Ok(1))
        );
        assert_eq!(
            parse_api_line("rhizo-accel-api skipped: no hosted model on this VMM\n"),
            Some(Err("no hosted model on this VMM".into()))
        );
        assert_eq!(parse_api_line("rhizo-accel-api writes=1\n"), None);
        assert_eq!(
            parse_api_line("rhizo-accel session_open_ns=1 token_rtt_ns=2\n"),
            None
        );
    }

    #[test]
    fn net_line_is_parsed() {
        assert_eq!(
            parse_net_line(
                "x\nrhizo-net pipe_rtt_ns=310 loopback_rtt_ns=4200 tcp_resume_ns=31000\n"
            ),
            Some((310, 4200, 31000))
        );
        assert_eq!(
            parse_net_line("rhizo-net pipe_rtt_ns=310 loopback_rtt_ns=4200\n"),
            None
        );
        assert_eq!(parse_net_line("rhizo-net pipe_rtt_ns=1\n"), None);
    }

    #[test]
    fn kpti_line_is_parsed() {
        assert_eq!(
            parse_kpti_line(
                "x\nrhizo-kpti default=0 syscall_kpti_ns=300 switch_kpti_ns=700 \
                 run_kpti_ns=9000\n"
            ),
            Some([300, 700, 9000])
        );
        assert_eq!(parse_kpti_line("rhizo-kpti syscall_ns=1\n"), None);
    }

    #[test]
    fn threads_line_is_parsed() {
        assert_eq!(
            parse_threads_line("x\nrhizo-threads create_ns=4200 futex_wake_ns=650\n"),
            Some((4200, 650))
        );
        assert_eq!(parse_threads_line("rhizo-threads create_ns=1\n"), None);
    }

    #[test]
    fn smp_line_is_parsed() {
        assert_eq!(
            parse_smp_line(
                "cpus: 4 online\nrhizo-smp cpus=4 serial_ns=800 parallel_ns=220 ipi_wake_ns=9000 \
                 threads1_ns=400 threads4_ns=110 shootdown_ns=3000 timer_error_ns=40000 \
                 syscalls_serial_ns=900 syscalls_parallel_ns=250 host_op_stall_ns=20000 \
                 host_op_stall_stopped_ns=900000 parallel_sets_ns=240 due_together_ns=2100000\n"
            ),
            Some(SmpLine {
                cpus: 4,
                serial_ns: 800,
                parallel_ns: 220,
                ipi_wake_ns: 9000,
                threads1_ns: 400,
                threads4_ns: 110,
                shootdown_ns: 3000,
                timer_error_ns: 40000,
                syscalls_serial_ns: 900,
                syscalls_parallel_ns: 250,
                host_op_stall_ns: 20000,
                host_op_stall_stopped_ns: 900000,
                parallel_sets_ns: 240,
                due_together_ns: 2_100_000,
            })
        );
        assert_eq!(parse_smp_line("rhizo-smp cpus=4 serial_ns=1\n"), None);
    }

    #[test]
    fn covert_line_gives_capacities() {
        let c =
            parse_covert_line("rhizo-covert period_ns=20000000 bits=100 errors=0 sets_errors=50\n")
                .expect("parsed");
        assert_eq!(c.bps(c.errors), 50.0, "every bit right: one per period");
        assert_eq!(c.bps(c.sets_errors), 0.0, "a coin toss carries nothing");
        assert_eq!(c.bps(100), 50.0, "every bit inverted carries as much");
        let tenth = c.bps(10);
        assert!(tenth > 26.0 && tenth < 27.0, "{tenth}");
        assert_eq!(parse_covert_line("rhizo-covert period_ns=1\n"), None);
    }

    #[test]
    fn covert_figures_are_never_gated() {
        let baseline = json!({"ungated": {}});
        assert!(!is_gated(&baseline, "ci", "covert.cpu_bps"));
        assert!(is_gated(&baseline, "ci", "cell.parallel_sets_us"));
    }

    #[test]
    fn fork_line_is_parsed() {
        let out = "rhizo-fork fork_ns=1 fork_touch_ns=2 fork_pt_frames=1 spawn_from_template_ns=4 \
                   large_write_bytes=5";
        assert_eq!(
            parse_fork_line(out),
            Some(ForkLine {
                fork_ns: 1,
                fork_touch_ns: 2,
                fork_pt_frames: 1,
                spawn_from_template_ns: 4,
                large_write_bytes: 5,
            })
        );
    }

    #[test]
    fn snapshot_line_is_parsed() {
        let out = "rhizo-snapshot suspend_ns=1 resume_ns=2 resume_eager_ns=3 resume_touch_ns=4 \
                   bytes=5 export_ns=6 import_ns=7 suspend_p90_ns=8 suspend_after_export_ns=9";
        assert_eq!(
            parse_snapshot_line(out),
            Some(SnapshotLine {
                suspend_ns: 1,
                resume_ns: 2,
                resume_eager_ns: 3,
                resume_touch_ns: 4,
                bytes: 5,
                export_ns: 6,
                import_ns: 7,
                suspend_p90_ns: 8,
                suspend_after_export_ns: 9,
            })
        );
    }

    #[test]
    fn cell_line_is_parsed() {
        let out = "rhizo-ready cycles=1\nrhizo-cell spawn_ns=12000 run_ns=30000 pt_frames=7 \
                   switch_ns=300 switch_untagged_ns=900\n";
        assert_eq!(
            parse_cell_line(out),
            Some(CellLine {
                spawn_ns: 12000,
                run_ns: 30000,
                pt_frames: 7,
                switch_ns: 300,
                switch_untagged_ns: 900,
            })
        );
        assert_eq!(parse_cell_line("rhizo-cell spawn_ns=x"), None);
    }
}
