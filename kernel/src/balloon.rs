//! Free page reporting (design D8 of `park-idle-cells`): the VM's balloon
//! device, if it offers page reporting, found as the network card is
//! (`wire`), and the reports of the frame allocator's free blocks that
//! were touched since their last report. Without the device nothing is
//! reported.

use crate::arch::console::BootConsole;
use crate::arch::platform::{self, Mmio};
use crate::memory::{self, DirectMap};
use crate::sync::Global;
use alloc::format;
use alloc::string::String;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use rhizo_hal::ConsoleWriter;
use rhizo_mm::frames::BLOCK_FRAMES;
use rhizo_virtio::balloon::{self, REPORT_MAX, VirtioBalloon};
use rhizo_virtio::{BALLOON_DEVICE, ProbeError, pci};

type Device = VirtioBalloon<Mmio, DirectMap>;

static DEVICE: Global<Option<Device>> = Global::new(None);
/// Whether [`DEVICE`] holds a device: read without its lock where frames
/// are freed.
static PRESENT: AtomicBool = AtomicBool::new(false);
/// Whether a CPU is reporting: another skips its report rather than wait.
static REPORTING: AtomicBool = AtomicBool::new(false);

/// Frames freed since the last report that start one: 16 MiB.
const THRESHOLD: usize = (16 << 20) / rhizo_mm::FRAME_SIZE as usize;
/// Free frames a report leaves the allocator at least, beyond what it
/// keeps for the kernel and reserved domains: 4 MiB, so that the blocks
/// it holds while the device reads them never make an allocation fail.
const ROOM: u64 = (4 << 20) / rhizo_mm::FRAME_SIZE;

/// How long the VM stays quiet, nothing freed, before what was freed
/// earlier is reported from the idle loop ([`idle`]).
const QUIET_NS: u64 = 1_000_000_000;

/// When the quiet period an idle CPU started ends ([`idle`]); `u64::MAX`:
/// none started.
static QUIET_UNTIL: AtomicU64 = AtomicU64::new(u64::MAX);

/// Blocks reported since boot.
static REPORTED: AtomicUsize = AtomicUsize::new(0);

/// How long a report waits for the device before it is given up on.
const WAIT_NS: u64 = 1_000_000_000;

/// When a report stops waiting: [`WAIT_NS`] after it starts by the clock,
/// or after 2^28 looks at the device if the clock's frequency is unknown.
fn give_up() -> impl FnMut() -> bool {
    let start = crate::cell::now_ns();
    let mut looks = 0u32;
    move || {
        looks += 1;
        crate::cell::now_ns().saturating_sub(start) >= WAIT_NS || looks >= 1 << 28
    }
}

fn say(what: core::fmt::Arguments) {
    let _ = writeln!(ConsoleWriter(&mut BootConsole), "balloon: {what}");
}

/// Brings up the first balloon device that offers page reporting, if any.
pub fn init() {
    let Some((at, dev)) = find() else {
        return;
    };
    say(format_args!("page reporting at {at}"));
    DEVICE.with(|d| *d = Some(dev));
    PRESENT.store(true, Ordering::Release);
}

/// Whether the VM has a balloon device that takes reports.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn present() -> bool {
    PRESENT.load(Ordering::Acquire)
}

/// Once frames freed since the last report reach the threshold, reports
/// the free blocks that stayed free over the whole period before, and
/// starts a new period. A block freed again within the period is being
/// reused: reported, the host would back it anew on its next first touch
/// (design D8 of `park-idle-cells`). Called where frames are freed in
/// bulk, outside every lock.
#[allow(dead_code)]
pub fn report_if_due() {
    if PRESENT.load(Ordering::Relaxed)
        && memory::with_frames(|f| f.freed_since_report() >= THRESHOLD).unwrap_or(false)
    {
        reports(true);
    }
}

/// A CPU is about to idle until `wake` (`None`: until woken), at `now`:
/// returns when it wakes at the latest. With frames freed since the last
/// period, the period ends and the CPU wakes [`QUIET_NS`] later. At that
/// look, with nothing freed since, the blocks free over the whole period
/// are reported (task 2.7 of `park-idle-cells`): memory freed just before
/// the VM goes quiet is given back, and a pause between rounds of work,
/// which frees again, is not enough. Called outside every lock.
pub fn idle(wake: Option<u64>, now: impl FnOnce() -> u64) -> Option<u64> {
    if !PRESENT.load(Ordering::Relaxed) {
        return wake;
    }
    let now = now();
    let mut until = QUIET_UNTIL.load(Ordering::Relaxed);
    if until == u64::MAX || now >= until {
        let freed = memory::with_frames(|f| f.freed_since_report()).unwrap_or(0);
        if freed == 0 {
            if until != u64::MAX {
                reports(true);
                QUIET_UNTIL.store(u64::MAX, Ordering::Relaxed);
            }
            return wake;
        }
        memory::with_frames(|f| f.settle_aged());
        until = now.saturating_add(QUIET_NS);
        QUIET_UNTIL.store(until, Ordering::Relaxed);
    }
    Some(wake.map_or(until, |w| w.min(until)))
}

/// Blocks reported since boot.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn reported() -> usize {
    REPORTED.load(Ordering::Relaxed)
}

/// Reports every free block touched since its last report, a report of at
/// most [`REPORT_MAX`] blocks at a time, and returns how many blocks it
/// reported: 0 without the device, or while another CPU reports.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn report() -> usize {
    reports(false)
}

/// Reports free blocks touched since their last report, those free over a
/// whole period only if `aged`, which then starts the next period.
fn reports(aged: bool) -> usize {
    if !PRESENT.load(Ordering::Acquire) || REPORTING.swap(true, Ordering::Acquire) {
        return 0;
    }
    let mut total = 0;
    let mut blocks = [0u64; REPORT_MAX];
    loop {
        let n = memory::with_frames(|f| {
            let spare = (f.free_frames() as u64).saturating_sub(memory::kept_frames(f) + ROOM);
            let room = (spare / BLOCK_FRAMES as u64).min(REPORT_MAX as u64) as usize;
            match aged {
                true => f.take_aged(&mut blocks[..room]),
                false => f.take_reportable(&mut blocks[..room]),
            }
        })
        .unwrap_or(0);
        if n == 0 {
            break;
        }
        let used = DEVICE.with(|d| {
            d.as_mut()
                .is_some_and(|d| d.report(&blocks[..n], &mut give_up()))
        });
        if !used {
            // The device may still discard them: they stay out of the
            // allocator, and nothing more is reported.
            PRESENT.store(false, Ordering::Release);
            say(format_args!(
                "no answer in {WAIT_NS} ns: {n} blocks kept out, reporting stops"
            ));
            break;
        }
        memory::with_frames(|f| {
            for &at in &blocks[..n] {
                f.return_reported(at);
            }
        });
        total += n;
        REPORTED.fetch_add(n, Ordering::Relaxed);
    }
    if aged {
        memory::with_frames(|f| f.settle_aged());
    }
    REPORTING.store(false, Ordering::Release);
    total
}

/// The first balloon device among the virtio-mmio transports the platform
/// lists, else on PCI bus 0 (BARs the VMM or the firmware assigned).
fn find() -> Option<(String, Device)> {
    let mut run: Option<(u64, usize)> = None;
    let alloc = &mut || {
        if run.is_none() {
            let start = memory::with_frames(|f| f.alloc_contiguous(balloon::FRAMES)).flatten()?;
            run = Some((start, 0));
        }
        let (start, used) = run.as_mut()?;
        if *used == balloon::FRAMES {
            return None;
        }
        *used += 1;
        Some(*start + (*used as u64 - 1) * rhizo_mm::FRAME_SIZE)
    };
    let mut found = None;
    platform::for_each_virtio_mmio(|base| {
        if found.is_some() {
            return;
        }
        match VirtioBalloon::probe(Mmio::new(base), DirectMap, alloc) {
            Ok(d) => found = Some((format!("virtio-mmio {base:#x}"), d)),
            Err(ProbeError::Other(_)) => {}
            Err(e) => say(format_args!("virtio-mmio at {base:#x}: {e:?}")),
        }
    });
    found.or_else(|| pci_device(alloc))
}

/// The first balloon device on PCI bus 0 (function 0 of each device).
fn pci_device(alloc: &mut dyn FnMut() -> Option<u64>) -> Option<(String, Device)> {
    let ecam = platform::pci_ecam()?;
    let regs = |(at, len)| platform::map_device(at, len).map(|()| Mmio::new(at));
    for device in 0..32u64 {
        let mut cfg = match regs((ecam + (device << 15), pci::FUNCTION_BYTES)) {
            Ok(cfg) => cfg,
            Err(e) => {
                say(format_args!("PCI bus 0: {e:?}"));
                return None;
            }
        };
        let r = match pci::regions(&mut cfg, BALLOON_DEVICE, None) {
            Ok(Some(r)) => r,
            Ok(None) => continue,
            Err(e) => {
                say(format_args!("virtio-pci 00:{device:02x}.0: {e:?}"));
                continue;
            }
        };
        let probed = match (regs(r.common), regs(r.notify), regs(r.device)) {
            (Ok(c), Ok(n), Ok(d)) => {
                let transport = pci::Transport::new(c, n, r.notify_multiplier, d);
                VirtioBalloon::probe_pci(transport, DirectMap, alloc).map_err(|e| format!("{e:?}"))
            }
            (Err(e), ..) | (_, Err(e), _) | (.., Err(e)) => Err(format!("{e:?}")),
        };
        match probed {
            Ok(d) => return Some((format!("virtio-pci 00:{device:02x}.0"), d)),
            Err(e) => say(format_args!("virtio-pci 00:{device:02x}.0: {e}")),
        }
    }
    None
}
