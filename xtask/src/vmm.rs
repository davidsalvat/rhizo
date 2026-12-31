//! Virtual machine monitors: launching a kernel, reading its console,
//! timing it from the host, and deciding how the run ended.

use crate::Result;
use crate::arch::{self, Arch};
use crate::hostnet::Servers;
use crate::tools;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// QEMU exit status produced by the kernel writing 0x10 to `isa-debug-exit`.
const QEMU_SUCCESS: i32 = (0x10 << 1) | 1;
/// QEMU exit status produced by the kernel writing 0x11 to `isa-debug-exit`.
const QEMU_FAILURE: i32 = (0x11 << 1) | 1;

/// Memory of a VM unless a run asks for more.
pub const DEFAULT_MEMORY_MIB: u32 = 128;

/// Line printed by the kernel (and the reference guest) when it is ready.
pub const READY_MARKER: &str = "rhizo-ready";

/// A supported virtual machine monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vmm {
    /// QEMU `virt` machine (AArch64 default).
    QemuVirt,
    /// QEMU `microvm` machine (x86_64 default).
    QemuMicrovm,
    /// QEMU `q35` machine (x86_64).
    QemuQ35,
    /// Firecracker.
    Firecracker,
    /// Cloud Hypervisor.
    CloudHypervisor,
}

impl Vmm {
    /// The VMMs of an architecture, in the order benchmarks report them.
    pub fn for_arch(arch: Arch) -> &'static [Vmm] {
        match arch {
            Arch::Aarch64 => &[Vmm::QemuVirt, Vmm::Firecracker, Vmm::CloudHypervisor],
            Arch::X86_64 => &[
                Vmm::QemuMicrovm,
                Vmm::QemuQ35,
                Vmm::Firecracker,
                Vmm::CloudHypervisor,
            ],
        }
    }

    /// The default VMM of an architecture.
    pub fn default_for(arch: Arch) -> Vmm {
        Vmm::for_arch(arch)[0]
    }

    /// Stable identifier used on the command line and in results.
    pub fn id(self) -> &'static str {
        match self {
            Vmm::QemuVirt => "qemu-virt",
            Vmm::QemuMicrovm => "qemu-microvm",
            Vmm::QemuQ35 => "qemu-q35",
            Vmm::Firecracker => "firecracker",
            Vmm::CloudHypervisor => "cloud-hypervisor",
        }
    }

    /// Parses an identifier (also accepts `virt`, `microvm` and `q35`).
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "qemu-virt" | "virt" => Ok(Vmm::QemuVirt),
            "qemu-microvm" | "microvm" => Ok(Vmm::QemuMicrovm),
            "qemu-q35" | "q35" => Ok(Vmm::QemuQ35),
            "qemu" => Ok(Vmm::default_for(arch::current())),
            "firecracker" | "fc" => Ok(Vmm::Firecracker),
            "cloud-hypervisor" | "ch" => Ok(Vmm::CloudHypervisor),
            other => Err(format!(
                "unknown VMM `{other}` (expected qemu-virt, qemu-microvm, qemu-q35, firecracker \
                 or cloud-hypervisor)"
            )),
        }
    }

    /// Whether the VMM needs KVM (QEMU can emulate instead).
    pub fn requires_kvm(self) -> bool {
        matches!(self, Vmm::Firecracker | Vmm::CloudHypervisor)
    }

    /// Whether the run's exit status carries the kernel's success/failure:
    /// QEMU's exit device on x86_64, semihosting under emulation on AArch64.
    fn has_exit_device(self, kvm: bool) -> bool {
        match self {
            Vmm::QemuMicrovm | Vmm::QemuQ35 => true,
            Vmm::QemuVirt => !kvm,
            _ => false,
        }
    }

    /// Command-line options telling the Rhizo kernel how to talk to this VMM.
    fn rhizo_cmdline(self, kvm: bool) -> &'static str {
        match self {
            Vmm::QemuMicrovm | Vmm::QemuQ35 => "console=e9 exit=debug-exit",
            Vmm::QemuVirt if kvm => "console=serial exit=psci",
            Vmm::QemuVirt => "console=serial exit=semihosting",
            Vmm::Firecracker if arch::current() == Arch::Aarch64 => "console=serial exit=psci",
            Vmm::Firecracker => "console=serial exit=i8042",
            Vmm::CloudHypervisor if arch::current() == Arch::Aarch64 => "console=serial exit=psci",
            Vmm::CloudHypervisor => "console=e9 exit=ch-acpi",
        }
    }

    /// Why this VMM cannot run here, if it cannot.
    pub fn unavailable_reason(self, accel: Accel) -> Option<String> {
        let arch = arch::current();
        if !Vmm::for_arch(arch).contains(&self) {
            return Some(format!("not a VMM for {}", arch.id()));
        }
        if self.requires_kvm() && !kvm_available() {
            return Some(format!(
                "needs KVM for {} guests (/dev/kvm unusable, or the host is not {})",
                arch.id(),
                arch.id()
            ));
        }
        if !self.requires_kvm() && accel == Accel::Kvm && !kvm_available() {
            return Some(
                "--accel kvm requested but KVM is not usable for this architecture".into(),
            );
        }
        None
    }
}

/// CPU acceleration for QEMU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accel {
    /// KVM when usable, otherwise emulation.
    Auto,
    /// Require KVM.
    Kvm,
    /// Always emulate (TCG).
    Tcg,
    /// Emulate, counting instructions (TCG with `-icount shift=0`): the
    /// guest's clock advances one nanosecond per instruction, so a kernel
    /// timing itself measures retired instructions, the same on every run
    /// (spec `profiling`).
    Icount,
}

impl Accel {
    /// Parses `auto`, `kvm`, `tcg` or `icount`.
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "auto" => Ok(Accel::Auto),
            "kvm" => Ok(Accel::Kvm),
            "tcg" => Ok(Accel::Tcg),
            "icount" => Ok(Accel::Icount),
            other => Err(format!(
                "unknown accelerator `{other}` (expected auto, kvm, tcg or icount)"
            )),
        }
    }

    /// The name [`parse`](Self::parse) reads.
    pub fn id(self) -> &'static str {
        match self {
            Accel::Auto => "auto",
            Accel::Kvm => "kvm",
            Accel::Tcg => "tcg",
            Accel::Icount => "icount",
        }
    }

    pub fn uses_kvm(self) -> bool {
        match self {
            Accel::Auto => kvm_available(),
            Accel::Kvm => true,
            Accel::Tcg | Accel::Icount => false,
        }
    }
}

/// Whether KVM can run guests of the selected architecture: `/dev/kvm` opens
/// for reading and writing, and the host CPU has that architecture.
pub fn kvm_available() -> bool {
    arch::current().is_native()
        && OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok()
}

/// What to boot.
#[derive(Debug, Clone)]
pub enum Guest {
    /// The Rhizo kernel image.
    Rhizo(PathBuf),
    /// The reference Linux guest: kernel image and initramfs.
    ReferenceLinux { kernel: PathBuf, initramfs: PathBuf },
}

/// How a VM run ended, as seen by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmResult {
    /// The kernel reported success.
    Passed,
    /// The kernel reported failure (exit status, panic or exception report).
    Failed,
    /// The VMM ended without a success or failure report.
    Abnormal(Option<i32>),
    /// The VM printed nothing for [`RunOptions::timeout`] and was killed.
    TimedOut,
    /// The VM ran for all of [`RunOptions::limit`], this long, and was
    /// killed.
    PastLimit(Duration),
    /// The run was stopped by the host right after the ready marker.
    StoppedAtReady,
}

/// Maps QEMU's process exit code to a [`VmResult`] (QEMU exit device).
pub fn interpret_exit(code: Option<i32>) -> VmResult {
    match code {
        Some(QEMU_SUCCESS) => VmResult::Passed,
        Some(QEMU_FAILURE) => VmResult::Failed,
        other => VmResult::Abnormal(other),
    }
}

/// Decides the result from the console for VMMs without an exit device.
pub fn interpret_console(output: &str, code: Option<i32>) -> VmResult {
    if output.contains("\nPANIC at") || output.contains("\nEXCEPTION:") {
        VmResult::Failed
    } else if output.contains("boot complete") || output.contains("test result: ok.") {
        VmResult::Passed
    } else {
        VmResult::Abnormal(code)
    }
}

/// Everything learned from one VM run.
#[derive(Debug)]
pub struct VmRun {
    /// How the run ended.
    pub result: VmResult,
    /// Console output.
    pub output: String,
    /// Host time from launching the VMM to receiving the ready marker.
    pub time_to_ready: Option<Duration>,
    /// Cycles reported in the ready marker (Rhizo only).
    pub ready_cycles: Option<u64>,
    /// The `rhizo-mark NAME` lines the guest printed, in order.
    pub marks: Vec<Mark>,
}

/// A `rhizo-mark NAME` line (design D6 of `add-reference-workloads`): when
/// the host read it, and the CPU time the VMM process had used by then.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub name: String,
    pub at: Duration,
    /// Nanoseconds every thread of the VMM process ran (`None` when
    /// `/proc` does not say).
    pub cpu_ns: Option<u64>,
    /// The VMM process's proportional set size in bytes (design D10 of
    /// `add-vm-comparison`; `None` when `/proc` does not say).
    pub pss_bytes: Option<u64>,
}

/// The proportional set size of process `pid` in bytes, from
/// `/proc/PID/smaps_rollup`.
pub fn process_pss_bytes(pid: u32) -> Option<u64> {
    pss_bytes(&fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?)
}

/// The `Pss:` line of an `smaps_rollup` text, in bytes.
pub fn pss_bytes(rollup: &str) -> Option<u64> {
    let kib = rollup
        .lines()
        .find_map(|l| l.strip_prefix("Pss:"))?
        .trim()
        .strip_suffix("kB")?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(kib * 1024)
}

/// Nanoseconds every thread of process `pid` has run, from the first field
/// of each `/proc/PID/task/TID/schedstat`.
pub fn process_cpu_ns(pid: u32) -> Option<u64> {
    let tasks = fs::read_dir(format!("/proc/{pid}/task")).ok()?;
    let mut total = 0;
    for task in tasks.flatten() {
        let text = fs::read_to_string(task.path().join("schedstat")).ok()?;
        total += text.split_whitespace().next()?.parse::<u64>().ok()?;
    }
    Some(total)
}

/// A reference workload a `bench-cell` kernel runs (spec `benchmarks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bench {
    /// `bench=laptop secs=IDLE llm=HOST:PORT`: the model answers after
    /// `llm_delay_ms`.
    Laptop { idle_secs: u16, llm_delay_ms: u32 },
    /// `bench=server cells=N secs=S`.
    Server { cells: u16, secs: u16 },
    /// `bench=compare mib=N`, with `agent=python` if `python` (change
    /// `add-vm-comparison`).
    Compare { mib: u16, python: bool },
    /// `bench=dataset`, with a disk.
    Dataset,
}

impl Bench {
    /// The kernel options for this workload on `vmm`.
    fn cmdline(self, vmm: Vmm) -> String {
        match self {
            Bench::Laptop {
                idle_secs,
                llm_delay_ms,
            } => {
                let llm = crate::hostnet::llm_option(vmm, llm_delay_ms)
                    .map(|o| format!(" {o}"))
                    .unwrap_or_default();
                format!(" bench=laptop secs={idle_secs}{llm}")
            }
            Bench::Dataset => " bench=dataset".into(),
            Bench::Server { cells, secs } => format!(" bench=server cells={cells} secs={secs}"),
            Bench::Compare { mib, python } => format!(
                " bench=compare mib={mib}{}",
                if python { " agent=python" } else { "" }
            ),
        }
    }
}

/// The `selfcheck=` that runs on CPUs without SMAP, SMEP and UMIP (change
/// `null-local-table`): QEMU hides them.
pub const NO_SMAP: &str = "no-smap";

/// Options for one run.
#[derive(Debug, Clone, Copy)]
pub struct RunOptions {
    /// Kill the VM once the ready marker arrives (benchmarks).
    pub stop_at_ready: bool,
    /// Kill the VM after this long without console output: a hang, not a
    /// long run that keeps making progress.
    pub timeout: Duration,
    /// Kill the VM after this long in all, whatever it prints: a hang that
    /// goes on printing (the test steps).
    pub limit: Option<Duration>,
    /// Echo console output to the terminal.
    pub echo: bool,
    /// QEMU acceleration.
    pub accel: Accel,
    /// Wait for gdb (QEMU only).
    pub gdb: bool,
    /// Give a Rhizo guest a network card where the VMM allows it, and the
    /// host servers its tests and benchmarks need (`hostnet`).
    pub network: bool,
    /// Attach QEMU `virt`'s card through virtio-pci instead of virtio-mmio
    /// (the other VMMs have a single transport: virtio-mmio on `microvm`
    /// and Firecracker, virtio-pci on `q35` and Cloud Hypervisor).
    pub pci_card: bool,
    /// Virtual CPUs of the VM.
    pub cpus: u32,
    /// Whether each virtual CPU gets a host core of its own (`rhizo up
    /// --pin`): QEMU names their threads, and Cloud Hypervisor never has
    /// two on hyperthreads of one core, whatever the threads' affinity.
    pub pin: bool,
    /// Have the kernel clear the CPU's buffers although the CPU does not
    /// show that it can (`rhizo up --clear-buffers`).
    pub clear_buffers: bool,
    /// Memory of the VM, in MiB.
    pub memory_mib: u32,
    /// A reference workload for a `bench-cell` Rhizo kernel.
    pub bench: Option<Bench>,
    /// The share of the in-kernel tests this VM runs (`shard=I/N`).
    pub shard: Option<(u16, u16)>,
    /// The harness self-check a test kernel runs instead of its tests
    /// (`selfcheck=NAME`, change `fewer-kernel-builds`).
    pub selfcheck: Option<&'static str>,
    /// A control kernel (spec `control-plane`): its console is the serial
    /// line, both ways, on the VMM's standard input and output, also where
    /// the kernel would otherwise use a debug port.
    pub control: bool,
    /// A control kernel reaches the accelerator broker of this program,
    /// `rhizo`, with its fake engine (`rhizo up --accelerator fake`): the
    /// file with the key of their link.
    pub broker: Option<&'static Path>,
    /// The file of a control kernel's store, its disk (`rhizo up --store`).
    pub store: Option<&'static Path>,
    /// A virtio socket device, for a control kernel's frames.
    pub vsock: Option<Vsock>,
    /// Cells without a memory limit leave memory free (`leave-free`), as
    /// `rhizo up` has them: what is measured is what runs.
    pub leave_free: bool,
}

/// A virtio socket device and how the host reaches it (change
/// `control-over-vsock`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vsock {
    /// QEMU's `vhost-vsock`, served by the host's kernel
    /// (`/dev/vhost-vsock`): the host connects an `AF_VSOCK` socket to the
    /// guest's context identifier `cid`, unique on the host.
    Vhost { cid: u32 },
    /// A Unix socket ([`Vsock::socket`]) where the host asks for a port
    /// with `CONNECT <port>\n`: Firecracker's and Cloud Hypervisor's own
    /// device.
    Unix { cid: u32 },
}

impl Vsock {
    /// The device a control kernel gets on `vmm`, or why there is none:
    /// Firecracker and Cloud Hypervisor always have one; QEMU has one when
    /// `/dev/vhost-vsock` is usable (made so with `sudo -n chmod` if it is
    /// not).
    pub fn for_vmm(vmm: Vmm) -> Result<Self> {
        // Unique on the host: the process, then a counter.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed) & 0x3f;
        let cid = 3 + ((std::process::id() << 6) | n);
        if vmm.requires_kvm() {
            Ok(Vsock::Unix { cid })
        } else if vhost_vsock_usable() {
            Ok(Vsock::Vhost { cid })
        } else {
            Err("/dev/vhost-vsock is missing or not usable".into())
        }
    }

    pub fn cid(self) -> u32 {
        match self {
            Vsock::Vhost { cid } | Vsock::Unix { cid } => cid,
        }
    }

    /// The Unix socket where the host connects to the guest.
    pub fn socket(self) -> PathBuf {
        std::env::temp_dir().join(format!("rhizo-vsock-{}.sock", self.cid()))
    }
}

/// Whether `/dev/vhost-vsock` opens for reading and writing. On a CI runner
/// (`CI` set), which is thrown away after the job, it is made so with
/// `sudo -n chmod 0666` if it does not (runners leave it to `root:kvm`);
/// the module is loaded first, since the device exists only once it is
/// (change `authenticate-control-channel`), and loading it on the first
/// open has udev set the old mode back. Elsewhere the host's permissions are
/// never widened: any local user could then reach the guests, so the control
/// line stays on serial until the user grants access (for example, by adding
/// themselves to the device's group).
fn vhost_vsock_usable() -> bool {
    const DEVICE: &str = "/dev/vhost-vsock";
    let opens = || {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(DEVICE)
            .is_ok()
    };
    let sudo = |args: &[&str]| {
        Command::new("sudo")
            .arg("-n")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    opens()
        || (std::env::var_os("CI").is_some()
            && sudo(&["modprobe", "vhost_vsock"])
            && sudo(&["udevadm", "settle"])
            && Path::new(DEVICE).exists()
            && sudo(&["chmod", "0666", DEVICE])
            && opens())
}

/// The console and exit options of a Rhizo kernel on `vmm`.
fn rhizo_args(vmm: Vmm, kvm: bool, opts: &RunOptions) -> String {
    let args = vmm.rhizo_cmdline(kvm);
    let args = match opts.control {
        true => args.replace("console=e9", "console=serial"),
        false => args.to_string(),
    };
    let clear = if opts.clear_buffers {
        " clear-buffers"
    } else {
        ""
    };
    // Tests and benchmarks start at the same time in every run.
    let time = opts.control.then(|| {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        format!(" time={}", now.map_or(0, |d| d.as_millis()))
    });
    args + if opts.leave_free { " leave-free" } else { "" } + clear + &time.unwrap_or_default()
}

/// The `shard=I/N` and `selfcheck=NAME` options for a Rhizo command line,
/// if any.
fn test_args(opts: &RunOptions) -> String {
    let shard = opts.shard.map(|(i, n)| format!(" shard={i}/{n}"));
    let check = opts.selfcheck.map(|name| format!(" selfcheck={name}"));
    shard.unwrap_or_default() + &check.unwrap_or_default()
}

/// Parses `rhizo-ready cycles=<n>` from console output.
pub fn parse_ready_cycles(output: &str) -> Option<u64> {
    let line = output.lines().find(|l| l.starts_with(READY_MARKER))?;
    let value = line.split("cycles=").nth(1)?;
    value.split_whitespace().next()?.parse().ok()
}

/// An empty disk for one VM (design D3 of `add-volumes`), a sparse file
/// removed with it.
struct Disk(PathBuf);

impl Disk {
    /// A store's default size with `rhizo up`: the cell benchmarks make 31
    /// volumes and one of 1 GiB in it, each with room to grow.
    const BYTES: u64 = 16 << 30;

    fn create(scratch: &Path) -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = scratch.join(format!("disk-{}-{n}.img", std::process::id()));
        let disk = Disk(path);
        fs::File::create(&disk.0)
            .and_then(|f| f.set_len(Self::BYTES))
            .map_err(|e| format!("cannot create {}: {e}", disk.0.display()))?;
        Ok(disk)
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Makes the process `cmd` starts get `signal` when the thread that starts
/// it ends, killed or not: that thread must live as long as the process is
/// wanted.
pub fn ends_with_this_thread(cmd: &mut Command, signal: libc::c_int) {
    let parent = std::process::id();
    let before_exec = move || {
        // SAFETY: both calls are async-signal-safe and touch no memory.
        let alone = unsafe {
            libc::prctl(libc::PR_SET_PDEATHSIG, signal);
            libc::getppid() as u32 != parent
        };
        match alone {
            // It ended before the call above.
            true => Err(std::io::Error::from_raw_os_error(libc::ESRCH)),
            false => Ok(()),
        }
    };
    // SAFETY: `before_exec` allocates nothing and takes no lock.
    unsafe { std::os::unix::process::CommandExt::pre_exec(cmd, before_exec) };
}

/// Builds the command that launches `guest` on `vmm`, with the raw image
/// `disk` as its disk, if any.
pub fn command(
    vmm: Vmm,
    guest: &Guest,
    opts: &RunOptions,
    disk: Option<&Path>,
    scratch: &Path,
) -> Result<Command> {
    match vmm {
        Vmm::QemuVirt | Vmm::QemuMicrovm | Vmm::QemuQ35 => Ok(qemu_command(vmm, guest, opts, disk)),
        Vmm::Firecracker => firecracker_command(guest, opts, disk, scratch),
        Vmm::CloudHypervisor => cloud_hypervisor_command(guest, opts, disk),
    }
}

/// Reference guest command line for `vmm`. `earlyprintk` is needed on QEMU
/// `microvm`, where Linux otherwise registers no serial console and `/init`
/// output is lost. On AArch64 the console is the PL011 (`ttyAMA0`) except on
/// Firecracker, which emulates a 16550 (`ttyS0`).
pub(crate) fn linux_cmdline(vmm: Vmm) -> &'static str {
    match (arch::current(), vmm) {
        (Arch::X86_64, _) => {
            "console=ttyS0 earlyprintk=ttyS0 quiet loglevel=0 panic=-1 reboot=k pci=off \
             nomodule rdinit=/init"
        }
        (Arch::Aarch64, Vmm::Firecracker) => {
            "console=ttyS0 quiet loglevel=0 panic=-1 nomodule rdinit=/init"
        }
        (Arch::Aarch64, _) => "console=ttyAMA0 quiet loglevel=0 panic=-1 nomodule rdinit=/init",
    }
}

fn qemu_command(vmm: Vmm, guest: &Guest, opts: &RunOptions, disk: Option<&Path>) -> Command {
    let kvm = opts.accel.uses_kvm();
    let mut cmd = Command::new(arch::current().qemu());
    // The microvm option ROM must stay enabled: it implements PVH boot for
    // -kernel. Each guest gets the smallest machine it needs: Rhizo needs no
    // legacy timers or interrupt controller; Linux needs them to calibrate its
    // clock when KVM's paravirtual clock is not available.
    match (vmm, guest) {
        // Without ACPI, `microvm` lists its virtio-mmio devices on the
        // kernel command line (`virtio_mmio.device=`), where Rhizo finds its
        // network card and its disk.
        (Vmm::QemuMicrovm, Guest::Rhizo(_))
            if opts.network || opts.vsock.is_some() || disk.is_some() =>
        {
            cmd.args([
                "-M",
                "microvm,rtc=off,pit=off,pic=off,isa-serial=on,acpi=off",
            ])
        }
        (Vmm::QemuMicrovm, Guest::Rhizo(_)) => {
            cmd.args(["-M", "microvm,rtc=off,pit=off,pic=off,isa-serial=on"])
        }
        (Vmm::QemuMicrovm, Guest::ReferenceLinux { .. }) => {
            cmd.args(["-M", "microvm,isa-serial=on"])
        }
        // GICv3: the interrupt controller Firecracker and Cloud Hypervisor
        // expose, and the only one Rhizo drives.
        (Vmm::QemuVirt, Guest::Rhizo(_)) => cmd.args(["-M", "virt,gic-version=3"]),
        (Vmm::QemuVirt, _) => cmd.args(["-M", "virt"]),
        _ => cmd.args(["-M", "q35"]),
    };
    let cpu = if vmm == Vmm::QemuVirt && kvm {
        "host"
    } else if opts.selfcheck == Some(NO_SMAP) {
        "max,-smap,-smep,-umip"
    } else {
        "max"
    };
    // Guest memory is never offered to the host for merging with equal pages
    // (design D2 of `contain-speculation`); QEMU does by default.
    cmd.args(["-machine", "mem-merge=off"]);
    cmd.args(["-cpu", cpu, "-m", &format!("{}M", opts.memory_mib)])
        .args(["-nodefaults", "-no-user-config"])
        .args(["-smp", &opts.cpus.to_string()])
        .args(["-display", "none", "-no-reboot"])
        .args(["-accel", if kvm { "kvm" } else { "tcg" }]);
    if opts.pin {
        // Each vCPU's thread is named `CPU <n>/…`, as `--pin` looks for it.
        cmd.args(["-name", "debug-threads=on"]);
    }
    if opts.accel == Accel::Icount {
        // Time jumps over idle periods instead of following the host's
        // clock, so nothing depends on the host.
        cmd.args(["-icount", "shift=0,sleep=off"]);
    }
    if vmm != Vmm::QemuVirt {
        cmd.args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"]);
    } else if !kvm {
        // Semihosting gives the run an exit status under emulation.
        cmd.arg("-semihosting");
    }
    match guest {
        Guest::Rhizo(kernel) => {
            if vmm == Vmm::QemuVirt || opts.control {
                cmd.args(["-serial", "stdio"]);
            } else {
                cmd.args(["-debugcon", "stdio", "-serial", "none"]);
            }
            let mut args = rhizo_args(vmm, kvm, opts);
            if opts.network
                && let crate::hostnet::Network::Qemu { cmdline } =
                    crate::hostnet::for_vmm(vmm, servers(opts))
            {
                cmd.args(["-netdev", "user,id=n0"]);
                if vmm == Vmm::QemuQ35 || (vmm == Vmm::QemuVirt && opts.pci_card) {
                    // A modern-only virtio-pci card, without the boot ROM.
                    cmd.args([
                        "-device",
                        "virtio-net-pci,netdev=n0,disable-legacy=on,romfile=",
                    ]);
                } else {
                    // A modern virtio-mmio network card.
                    cmd.args(["-device", "virtio-net-device,netdev=n0"])
                        .args(["-global", "virtio-mmio.force-legacy=false"]);
                }
                args += &cmdline;
            }
            qemu_vsock(&mut cmd, vmm, opts);
            qemu_balloon(&mut cmd, vmm, opts);
            if let Some(disk) = disk {
                qemu_disk(&mut cmd, vmm, opts, disk);
            }
            if let Some(bench) = opts.bench {
                args += &bench.cmdline(vmm);
            }
            args += &test_args(opts);
            cmd.arg("-kernel").arg(kernel).args(["-append", &args]);
        }
        Guest::ReferenceLinux { kernel, initramfs } => {
            cmd.args(["-serial", "stdio"])
                .arg("-kernel")
                .arg(kernel)
                .arg("-initrd")
                .arg(initramfs)
                .args(["-append", linux_cmdline(vmm)]);
        }
    }
    if opts.gdb {
        cmd.args(["-s", "-S"]);
    }
    cmd
}

/// The host servers a VM of `opts` reaches: a control kernel's VM may be a
/// user's, and gets none of the tests'.
fn servers(opts: &RunOptions) -> Servers {
    match (opts.control, opts.broker) {
        (false, _) => Servers::Tests,
        (true, Some(key)) => Servers::Broker(key),
        (true, None) => Servers::None,
    }
}

/// QEMU's `vhost-vsock` for `opts.vsock`: virtio-pci on `q35`, virtio-mmio
/// elsewhere.
fn qemu_vsock(cmd: &mut Command, vmm: Vmm, opts: &RunOptions) {
    let Some(Vsock::Vhost { cid }) = opts.vsock else {
        return;
    };
    if vmm == Vmm::QemuQ35 {
        cmd.args(["-device", &format!("vhost-vsock-pci,guest-cid={cid}")]);
    } else {
        cmd.args(["-device", &format!("vhost-vsock-device,guest-cid={cid}")])
            .args(["-global", "virtio-mmio.force-legacy=false"]);
    }
}

/// A balloon device that only takes reports of free memory (design D8 of
/// `park-idle-cells`), for in-kernel tests and cell benchmarks (the VMs
/// with a network card): virtio-pci on `q35`, virtio-mmio elsewhere.
fn qemu_balloon(cmd: &mut Command, vmm: Vmm, opts: &RunOptions) {
    if !opts.network {
        return;
    }
    if vmm == Vmm::QemuQ35 {
        cmd.args([
            "-device",
            "virtio-balloon-pci,free-page-reporting=on,disable-legacy=on",
        ]);
    } else {
        cmd.args(["-device", "virtio-balloon-device,free-page-reporting=on"])
            .args(["-global", "virtio-mmio.force-legacy=false"]);
    }
}

/// `disk` as a modern virtio disk whose flushes reach the host's file, on
/// the transport the network card has.
fn qemu_disk(cmd: &mut Command, vmm: Vmm, opts: &RunOptions, disk: &Path) {
    let drive = format!(
        "file={},if=none,id=d0,format=raw,cache=writeback",
        disk.display()
    );
    cmd.args(["-drive", &drive]);
    if vmm == Vmm::QemuQ35 || (vmm == Vmm::QemuVirt && opts.pci_card) {
        cmd.args(["-device", "virtio-blk-pci,drive=d0,disable-legacy=on"]);
    } else {
        cmd.args(["-device", "virtio-blk-device,drive=d0"])
            .args(["-global", "virtio-mmio.force-legacy=false"]);
    }
}

fn firecracker_command(
    guest: &Guest,
    opts: &RunOptions,
    disk: Option<&Path>,
    scratch: &Path,
) -> Result<Command> {
    let binary = tools::firecracker()?;
    let path = scratch.join(format!("firecracker-{}.json", std::process::id()));
    fs::write(&path, firecracker_config(guest, opts, disk))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let mut cmd = Command::new(binary);
    cmd.arg("--no-api")
        .arg("--config-file")
        .arg(&path)
        .args(["--level", "Error"]);
    Ok(cmd)
}

/// Firecracker's configuration file for `guest`.
fn firecracker_config(guest: &Guest, opts: &RunOptions, disk: Option<&Path>) -> String {
    let (kernel, initrd, mut args) = match guest {
        Guest::Rhizo(kernel) => (
            kernel.clone(),
            None,
            rhizo_args(Vmm::Firecracker, true, opts),
        ),
        Guest::ReferenceLinux { kernel, initramfs } => (
            kernel.clone(),
            Some(initramfs.clone()),
            linux_cmdline(Vmm::Firecracker).to_string(),
        ),
    };
    let mut interfaces = String::new();
    if opts.network
        && matches!(guest, Guest::Rhizo(_))
        && let crate::hostnet::Network::Tap { tap, cmdline } =
            crate::hostnet::for_vmm(Vmm::Firecracker, servers(opts))
    {
        interfaces = format!(
            "{{\"iface_id\": \"net0\", \"host_dev_name\": {tap:?}, \"guest_mac\": \"06:00:ac:10:00:02\"}}"
        );
        args += &cmdline;
    }
    if let (Some(bench), Guest::Rhizo(_)) = (opts.bench, guest) {
        args += &bench.cmdline(Vmm::Firecracker);
    }
    if matches!(guest, Guest::Rhizo(_)) {
        args += &test_args(opts);
    }
    let initrd_json = match &initrd {
        Some(path) => format!(", \"initrd_path\": {:?}", path.display().to_string()),
        None => String::new(),
    };
    let vsock = match opts.vsock {
        Some(v) => format!(
            ", \"vsock\": {{\"guest_cid\": {}, \"uds_path\": {:?}}}",
            v.cid(),
            v.socket().display().to_string()
        ),
        None => String::new(),
    };
    // As on QEMU (`qemu_balloon`).
    let balloon = if opts.network && matches!(guest, Guest::Rhizo(_)) {
        ", \"balloon\": {\"amount_mib\": 0, \"deflate_on_oom\": false, \"free_page_reporting\": true}"
    } else {
        ""
    };
    // Without `Writeback` the device takes no flush.
    let drive = disk.map_or(String::new(), |disk| {
        format!(
            "{{\"drive_id\": \"disk\", \"path_on_host\": {:?}, \"is_root_device\": false, \
             \"is_read_only\": false, \"cache_type\": \"Writeback\"}}",
            disk.display().to_string()
        )
    });
    format!(
        "{{\"boot-source\": {{\"kernel_image_path\": {:?}, \"boot_args\": {:?}{initrd_json}}}, \
         \"drives\": [{drive}], \"network-interfaces\": [{interfaces}], \
         \"machine-config\": {{\"vcpu_count\": {}, \"mem_size_mib\": {}}}{vsock}{balloon}}}",
        kernel.display().to_string(),
        args,
        opts.cpus,
        opts.memory_mib
    )
}

fn cloud_hypervisor_command(
    guest: &Guest,
    opts: &RunOptions,
    disk: Option<&Path>,
) -> Result<Command> {
    let mut cmd = Command::new(tools::cloud_hypervisor()?);
    cloud_hypervisor_args(&mut cmd, guest, opts, disk);
    Ok(cmd)
}

/// Cloud Hypervisor's arguments for `guest`.
fn cloud_hypervisor_args(cmd: &mut Command, guest: &Guest, opts: &RunOptions, disk: Option<&Path>) {
    let scheduling = if opts.pin {
        ",core_scheduling=vcpu"
    } else {
        ""
    };
    cmd.args(["--cpus", &format!("boot={}{scheduling}", opts.cpus)])
        .args(["--memory", &format!("size={}M", opts.memory_mib)])
        .args(["--console", "off"]);
    match guest {
        Guest::Rhizo(kernel) => {
            let mut args = rhizo_args(Vmm::CloudHypervisor, true, opts);
            if opts.network
                && let crate::hostnet::Network::Tap { tap, cmdline } =
                    crate::hostnet::for_vmm(Vmm::CloudHypervisor, servers(opts))
            {
                // A virtio-pci card on the tap device.
                cmd.args(["--net", &format!("tap={tap},mac=06:00:ac:10:01:02")]);
                args += &cmdline;
            }
            // Its serial line takes input only from a terminal: a control
            // kernel's frames take the socket device (design D5 of
            // `control-over-vsock`).
            if let Some(v) = opts.vsock {
                let socket = v.socket();
                cmd.args([
                    "--vsock",
                    &format!("cid={},socket={}", v.cid(), socket.display()),
                ]);
            }
            // As on QEMU (`qemu_balloon`).
            if opts.network {
                cmd.args(["--balloon", "size=0,free_page_reporting=on"]);
            }
            // An image whose type it guesses keeps its first sector read-only.
            if let Some(disk) = disk {
                let disk = format!("path={},image_type=raw", disk.display());
                cmd.args(["--disk", &disk]);
            }
            if let Some(bench) = opts.bench {
                args += &bench.cmdline(Vmm::CloudHypervisor);
            }
            args += &test_args(opts);
            cmd.arg("--kernel").arg(kernel).args(["--cmdline", &args]);
            if arch::current() == Arch::X86_64 && !opts.control {
                cmd.args(["--serial", "off", "--debug-console", "tty"]);
            } else {
                cmd.args(["--serial", "tty"]);
            }
        }
        Guest::ReferenceLinux { kernel, initramfs } => {
            cmd.arg("--kernel")
                .arg(kernel)
                .arg("--initramfs")
                .arg(initramfs)
                .args(["--cmdline", linux_cmdline(Vmm::CloudHypervisor)])
                .args(["--serial", "tty"]);
        }
    }
}

/// Boots `guest` on `vmm`, streams and captures its console, and measures
/// the time from launching the VMM to the ready marker.
pub fn run(vmm: Vmm, guest: &Guest, opts: RunOptions) -> Result<VmRun> {
    if let Some(reason) = vmm.unavailable_reason(opts.accel) {
        return Err(format!("{} is not available: {reason}", vmm.id()));
    }
    let scratch = tools::dir()?;
    // As the balloon device, for in-kernel tests and cell benchmarks; and for
    // those counted in instructions, which have no network.
    let wanted = opts.network || opts.accel == Accel::Icount;
    let wanted = match opts.bench {
        Some(bench) => bench == Bench::Dataset,
        None => wanted,
    };
    let disk = (wanted && matches!(guest, Guest::Rhizo(_)))
        .then(|| Disk::create(&scratch))
        .transpose()?;
    let disk = disk.as_ref().map(|d| d.0.as_path());
    watch(vmm, command(vmm, guest, &opts, disk, &scratch)?, &opts)
}

/// Runs `cmd`, which starts a VM of `vmm`, as [`run`] says.
fn watch(vmm: Vmm, mut cmd: Command, opts: &RunOptions) -> Result<VmRun> {
    cmd.stdin(if opts.gdb {
        Stdio::inherit()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    if std::env::var_os("RHIZO_PRINT_VMM_COMMAND").is_some() {
        eprintln!("[xtask] {cmd:?}");
    }
    let started = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to start {} (is it installed?): {e}", vmm.id()))?;

    let pid = child.id();
    let marks = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::new(Mutex::new(Vec::new()));
    // Milliseconds since `started` of the last console output.
    let last_output = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let ready_at: Arc<Mutex<Option<Duration>>> = Arc::new(Mutex::new(None));
    let ready_flag = Arc::new(AtomicBool::new(false));

    let mut stdout = child.stdout.take().expect("stdout is piped");
    let reader = {
        let captured = Arc::clone(&captured);
        let ready_at = Arc::clone(&ready_at);
        let ready_flag = Arc::clone(&ready_flag);
        let last_output = Arc::clone(&last_output);
        let marks = Arc::clone(&marks);
        let echo = opts.echo;
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            // Where the first line not yet looked at for a mark starts.
            let mut line_start = 0;
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let now = started.elapsed();
                last_output.store(now.as_millis() as u64, Ordering::Relaxed);
                let chunk = &buf[..n];
                if echo {
                    crate::report::raw(chunk);
                }
                let mut all = captured.lock().expect("capture lock");
                let search_from = all.len().saturating_sub(READY_MARKER.len());
                all.extend_from_slice(chunk);
                while let Some(end) = all[line_start..].iter().position(|&b| b == b'\n') {
                    let line = &all[line_start..line_start + end];
                    if let Some(name) = line.strip_prefix(b"rhizo-mark ") {
                        marks.lock().expect("marks lock").push(Mark {
                            name: String::from_utf8_lossy(name).trim().to_string(),
                            at: now,
                            cpu_ns: process_cpu_ns(pid),
                            pss_bytes: process_pss_bytes(pid),
                        });
                    }
                    line_start += end + 1;
                }
                if !ready_flag.load(Ordering::Relaxed)
                    && contains(&all[search_from..], READY_MARKER.as_bytes())
                {
                    *ready_at.lock().expect("ready lock") = Some(now);
                    ready_flag.store(true, Ordering::Release);
                }
            }
        })
    };
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let stderr_reader = thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });

    let result = loop {
        if opts.stop_at_ready && ready_flag.load(Ordering::Acquire) {
            // Give the line a moment to complete, then stop the VM.
            thread::sleep(Duration::from_millis(2));
            let _ = child.kill();
            let _ = child.wait();
            break VmResult::StoppedAtReady;
        }
        match child.try_wait() {
            Ok(Some(status)) => break finish(vmm, opts.accel.uses_kvm(), status.code(), &captured),
            Ok(None)
                if started.elapsed()
                    >= Duration::from_millis(last_output.load(Ordering::Relaxed))
                        + opts.timeout =>
            {
                let _ = child.kill();
                let _ = child.wait();
                break VmResult::TimedOut;
            }
            Ok(None) if opts.limit.is_some_and(|l| started.elapsed() >= l) => {
                let _ = child.kill();
                let _ = child.wait();
                break VmResult::PastLimit(opts.limit.expect("just seen"));
            }
            Ok(None) => thread::sleep(Duration::from_millis(1)),
            Err(e) => return Err(format!("failed to wait for {}: {e}", vmm.id())),
        }
    };
    let _ = reader.join();
    let stderr_text = stderr_reader.join().unwrap_or_default();

    let output = String::from_utf8_lossy(&captured.lock().expect("capture lock")).into_owned();
    let killed = match result {
        VmResult::TimedOut => Some(format!("{}s without output", opts.timeout.as_secs())),
        VmResult::PastLimit(l) => Some(format!("{}s in all, still printing", l.as_secs())),
        _ => None,
    };
    if let (Some(after), true) = (&killed, opts.echo) {
        crate::report::text(&format!("\n[xtask] VM killed after {after}"));
    }
    if (killed.is_some() || matches!(result, VmResult::Abnormal(_)))
        && !stderr_text.trim().is_empty()
    {
        crate::report::text(&format!(
            "[xtask] {} stderr:\n{}",
            vmm.id(),
            stderr_text.trim_end()
        ));
    }
    let time_to_ready = *ready_at.lock().expect("ready lock");
    Ok(VmRun {
        result: match result {
            // A VMM without an exit device that we stopped is judged by output.
            VmResult::StoppedAtReady => VmResult::StoppedAtReady,
            other => other,
        },
        ready_cycles: parse_ready_cycles(&output),
        time_to_ready,
        output,
        marks: std::mem::take(&mut *marks.lock().expect("marks lock")),
    })
}

fn finish(vmm: Vmm, kvm: bool, code: Option<i32>, captured: &Mutex<Vec<u8>>) -> VmResult {
    if vmm.has_exit_device(kvm) {
        interpret_exit(code)
    } else {
        let output = String::from_utf8_lossy(&captured.lock().expect("capture lock")).into_owned();
        interpret_console(&output, code)
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spec `kernel-testing`, "A hang that goes on printing". The stand-in
    /// for the VM would end by itself after 20 s.
    #[test]
    fn a_vm_that_prints_for_ever_is_ended_by_the_limit() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "for i in $(seq 100); do echo tick; sleep 0.2; done"]);
        let limit = Duration::from_secs(2);
        let opts = RunOptions {
            timeout: Duration::from_secs(60),
            limit: Some(limit),
            ..control_options(None)
        };
        let run = watch(Vmm::QemuVirt, cmd, &opts).unwrap();
        assert_eq!(run.result, VmResult::PastLimit(limit));
        assert!(run.output.starts_with("tick\n"), "{}", run.output);
    }

    #[test]
    fn pss_comes_from_smaps_rollup() {
        let rollup = "55d0c0000000-7ffd00000000 ---p 00000000 00:00 0 [rollup]\n\
                      Rss:              528392 kB\n\
                      Pss:              131337 kB\n\
                      Pss_Anon:         120000 kB\n";
        assert_eq!(pss_bytes(rollup), Some(131_337 * 1024));
        assert_eq!(pss_bytes("Rss: 1 kB\n"), None);
        let own = process_pss_bytes(std::process::id()).expect("this process's PSS");
        assert!(own > 0);
    }

    #[test]
    fn exit_codes_map_to_results() {
        assert_eq!(interpret_exit(Some(33)), VmResult::Passed);
        assert_eq!(interpret_exit(Some(35)), VmResult::Failed);
        assert_eq!(interpret_exit(Some(0)), VmResult::Abnormal(Some(0)));
        assert_eq!(interpret_exit(None), VmResult::Abnormal(None));
    }

    #[test]
    fn console_decides_for_vmms_without_exit_device() {
        assert_eq!(
            interpret_console("x\nboot complete\n", Some(0)),
            VmResult::Passed
        );
        assert_eq!(
            interpret_console("test result: ok. 3 passed", Some(0)),
            VmResult::Passed
        );
        assert_eq!(
            interpret_console("boot complete\nPANIC at a.rs:1:1: x", Some(0)),
            VmResult::Failed
        );
        assert_eq!(
            interpret_console("\nEXCEPTION: page fault", None),
            VmResult::Failed
        );
        assert_eq!(
            interpret_console("Rhizo 0.1.0\n", Some(1)),
            VmResult::Abnormal(Some(1))
        );
    }

    #[test]
    fn ready_cycles_are_parsed() {
        assert_eq!(
            parse_ready_cycles("Rhizo\nrhizo-ready cycles=1234\nboot"),
            Some(1234)
        );
        assert_eq!(parse_ready_cycles("rhizo-ready linux\n"), None);
        assert_eq!(parse_ready_cycles("nothing"), None);
    }

    #[test]
    fn vmm_names_round_trip() {
        for arch in [Arch::Aarch64, Arch::X86_64] {
            for &vmm in Vmm::for_arch(arch) {
                assert_eq!(Vmm::parse(vmm.id()), Ok(vmm));
            }
        }
        assert_eq!(Vmm::parse("q35"), Ok(Vmm::QemuQ35));
        assert_eq!(Vmm::parse("virt"), Ok(Vmm::QemuVirt));
        assert!(Vmm::parse("xen").is_err());
        assert_eq!(Vmm::default_for(Arch::Aarch64), Vmm::QemuVirt);
        assert_eq!(Vmm::default_for(Arch::X86_64), Vmm::QemuMicrovm);
    }

    #[test]
    fn rhizo_cmdlines_pick_console_and_exit() {
        assert_eq!(
            Vmm::QemuMicrovm.rhizo_cmdline(false),
            "console=e9 exit=debug-exit"
        );
        assert_eq!(
            Vmm::QemuVirt.rhizo_cmdline(false),
            "console=serial exit=semihosting"
        );
        assert_eq!(
            Vmm::QemuVirt.rhizo_cmdline(true),
            "console=serial exit=psci"
        );
        assert!(
            Vmm::Firecracker
                .rhizo_cmdline(true)
                .contains("console=serial")
        );
    }

    fn control_options(vsock: Option<Vsock>) -> RunOptions {
        RunOptions {
            network: false,
            vsock,
            ..crate::control::run_options(Accel::Tcg, 1, DEFAULT_MEMORY_MIB)
        }
    }

    fn args_of(cmd: &Command) -> String {
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        args.join(" ")
    }

    #[test]
    fn control_kernels_on_firecracker_and_cloud_hypervisor_get_a_socket_device() {
        let guest = Guest::Rhizo(PathBuf::from("/k"));
        let (Ok(a), Ok(b)) = (
            Vsock::for_vmm(Vmm::Firecracker),
            Vsock::for_vmm(Vmm::CloudHypervisor),
        ) else {
            panic!("they always have one");
        };
        assert!(matches!(a, Vsock::Unix { .. }) && matches!(b, Vsock::Unix { .. }));
        assert_ne!(a.cid(), b.cid(), "each VM its own");
        assert!(a.cid() > 2, "0 to 2 are reserved");
        let config = firecracker_config(&guest, &control_options(Some(a)), None);
        let expected = format!(
            "\"vsock\": {{\"guest_cid\": {}, \"uds_path\": {:?}}}",
            a.cid(),
            a.socket().display().to_string()
        );
        assert!(config.contains(&expected), "{config}");
        let mut cmd = Command::new("cloud-hypervisor");
        cloud_hypervisor_args(&mut cmd, &guest, &control_options(Some(b)), None);
        let args = args_of(&cmd);
        let expected = format!("--vsock cid={},socket={}", b.cid(), b.socket().display());
        assert!(args.contains(&expected), "{args}");
        assert!(!firecracker_config(&guest, &control_options(None), None).contains("vsock"));
    }

    /// `rhizo up` boots its VM with these options: no test server starts for
    /// it, and nothing is built.
    #[test]
    fn a_control_vm_is_told_of_no_test_server() {
        let guest = Guest::Rhizo(PathBuf::from("/k"));
        let opts = RunOptions {
            network: true,
            ..control_options(None)
        };
        let args = args_of(&qemu_command(Vmm::QemuMicrovm, &guest, &opts, None));
        let kernel = args.rsplit("-append ").next().unwrap();
        assert!(kernel.contains(" ip=dhcp"), "{kernel}");
        for server in [" echo=", " llm=", " accel=", " hosted=", " api="] {
            assert!(!kernel.contains(server), "{server} in {kernel}");
        }
    }

    #[test]
    fn a_pinned_vm_has_threads_to_pin_and_cores_to_itself() {
        let guest = Guest::Rhizo(PathBuf::from("/k"));
        let opts = |pin| RunOptions {
            pin,
            ..control_options(None)
        };
        for vmm in [Vmm::QemuVirt, Vmm::QemuMicrovm, Vmm::QemuQ35] {
            let args = |pin| args_of(&qemu_command(vmm, &guest, &opts(pin), None));
            assert!(args(true).contains("-name debug-threads=on"), "{vmm:?}");
            assert!(!args(false).contains("debug-threads"), "{vmm:?}");
        }
        let args = |pin| {
            let mut cmd = Command::new("cloud-hypervisor");
            cloud_hypervisor_args(&mut cmd, &guest, &opts(pin), None);
            args_of(&cmd)
        };
        assert!(args(true).contains("--cpus boot=1,core_scheduling=vcpu "));
        assert!(args(false).contains("--cpus boot=1 "));
    }

    #[test]
    fn no_vmm_offers_guest_memory_for_merging() {
        let guest = Guest::Rhizo(PathBuf::from("/k"));
        let opts = control_options(None);
        for vmm in [Vmm::QemuVirt, Vmm::QemuMicrovm, Vmm::QemuQ35] {
            let args = args_of(&qemu_command(vmm, &guest, &opts, None));
            assert!(args.contains("-machine mem-merge=off"), "{args}");
        }
        let mut cmd = Command::new("cloud-hypervisor");
        cloud_hypervisor_args(&mut cmd, &guest, &opts, None);
        assert!(!args_of(&cmd).contains("mergeable"), "off by default");
    }

    #[test]
    fn vms_with_a_network_card_get_a_reporting_balloon_on_qemu() {
        let opts = |network| RunOptions {
            network,
            ..control_options(None)
        };
        let args = |vmm, network| {
            let mut cmd = Command::new("qemu");
            qemu_balloon(&mut cmd, vmm, &opts(network));
            args_of(&cmd)
        };
        assert_eq!(
            args(Vmm::QemuQ35, true),
            "-device virtio-balloon-pci,free-page-reporting=on,disable-legacy=on"
        );
        for vmm in [Vmm::QemuMicrovm, Vmm::QemuVirt] {
            assert!(
                args(vmm, true).starts_with("-device virtio-balloon-device,free-page-reporting=on")
            );
            assert_eq!(args(vmm, false), "", "none without a network card");
        }
    }

    #[test]
    fn a_disk_takes_flushes_and_writes_everywhere_on_every_vmm() {
        let guest = Guest::Rhizo(PathBuf::from("/k"));
        let opts = control_options(None);
        let qemu = |vmm, pci_card, disk| {
            let opts = RunOptions { pci_card, ..opts };
            args_of(&qemu_command(vmm, &guest, &opts, disk))
        };
        let disk = Some(Path::new("/d"));
        let drive = "-drive file=/d,if=none,id=d0,format=raw,cache=writeback";
        for (vmm, pci_card, device) in [
            (Vmm::QemuVirt, false, "virtio-blk-device,drive=d0"),
            (Vmm::QemuMicrovm, false, "virtio-blk-device,drive=d0"),
            (
                Vmm::QemuVirt,
                true,
                "virtio-blk-pci,drive=d0,disable-legacy=on",
            ),
            (
                Vmm::QemuQ35,
                false,
                "virtio-blk-pci,drive=d0,disable-legacy=on",
            ),
        ] {
            let args = qemu(vmm, pci_card, disk);
            assert!(
                args.contains(&format!("{drive} -device {device}")),
                "{args}"
            );
            assert!(!qemu(vmm, pci_card, None).contains("virtio-blk"));
        }
        let config = firecracker_config(&guest, &opts, disk);
        assert!(config.contains("\"path_on_host\": \"/d\""), "{config}");
        assert!(config.contains("\"cache_type\": \"Writeback\""), "{config}");
        assert!(firecracker_config(&guest, &opts, None).contains("\"drives\": []"));
        let mut cmd = Command::new("cloud-hypervisor");
        cloud_hypervisor_args(&mut cmd, &guest, &opts, disk);
        assert!(args_of(&cmd).contains("--disk path=/d,image_type=raw"));
    }

    #[test]
    fn control_kernels_on_qemu_get_vhost_vsock() {
        let guest = Guest::Rhizo(PathBuf::from("/k"));
        let opts = control_options(Some(Vsock::Vhost { cid: 77 }));
        let scratch = Path::new("/tmp");
        let args = |vmm| args_of(&command(vmm, &guest, &opts, None, scratch).unwrap());
        let microvm = args(Vmm::QemuMicrovm);
        assert!(microvm.contains("-device vhost-vsock-device,guest-cid=77"));
        assert!(
            microvm.contains("acpi=off"),
            "virtio-mmio listed on the command line"
        );
        assert!(microvm.contains("virtio-mmio.force-legacy=false"));
        assert!(args(Vmm::QemuQ35).contains("-device vhost-vsock-pci,guest-cid=77"));
        assert!(args(Vmm::QemuVirt).contains("-device vhost-vsock-device,guest-cid=77"));
        let none =
            args_of(&command(Vmm::QemuQ35, &guest, &control_options(None), None, scratch).unwrap());
        assert!(!none.contains("vsock"));
    }

    #[test]
    fn exit_status_carriers() {
        assert!(Vmm::QemuQ35.has_exit_device(true));
        assert!(
            Vmm::QemuVirt.has_exit_device(false),
            "semihosting under emulation"
        );
        assert!(
            !Vmm::QemuVirt.has_exit_device(true),
            "no semihosting under KVM"
        );
        assert!(!Vmm::Firecracker.has_exit_device(true));
    }
}
