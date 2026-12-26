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
use rhizo_mm::quiet::{Look, Quiet};
use rhizo_virtio::balloon::{self, REPORT_MAX, VirtioBalloon};
use rhizo_virtio::{BALLOON_DEVICE, ProbeError, pci};

type Device = VirtioBalloon<Mmio, DirectMap>;

static DEVICE: Global<Option<Device>> = Global::new(None);
/// Whether [`DEVICE`] holds a device: read without its lock where frames
/// are freed.
static PRESENT: AtomicBool = AtomicBool::new(false);
/// When the last reports ended and their first block, and how many there were.
#[cfg(feature = "ktest")]
pub static LAST: [[AtomicU64; 2]; 8] = [const { [const { AtomicU64::new(0) }; 2] }; 8];
#[cfg(feature = "ktest")]
pub static REPORTS: AtomicUsize = AtomicUsize::new(0);
/// Whether a CPU is reporting: another skips its report rather than wait.
static REPORTING: AtomicBool = AtomicBool::new(false);
/// Set while an in-kernel test arranges free blocks that no report of the
/// kernel's own may take ([`paused`]); read only under [`REPORTING`].
#[cfg(feature = "ktest")]
static PAUSED: AtomicBool = AtomicBool::new(false);

/// Frames freed since the last report that start one: 16 MiB.
const THRESHOLD: usize = (16 << 20) / rhizo_mm::FRAME_SIZE as usize;
/// Free frames a report leaves the allocator at least, beyond what it
/// keeps for the kernel and reserved domains: 4 MiB, so that the blocks
/// it holds while the device reads them never make an allocation fail.
const ROOM: u64 = (4 << 20) / rhizo_mm::FRAME_SIZE;

/// The idle loop's period ([`idle`]).
static QUIET: Global<Quiet> = Global::new(Quiet::new());

/// The longest look of [`idle`] with the device, and the longest report of
/// [`report_if_due`], in nanoseconds.
static LONGEST_LOOK_NS: AtomicU64 = AtomicU64::new(0);
static LONGEST_DUE_NS: AtomicU64 = AtomicU64::new(0);

/// Blocks reported since boot.
static REPORTED: AtomicUsize = AtomicUsize::new(0);
/// Of those, blocks the host had been given before: handed out and freed
/// again since (design D2 of `report-what-stays-free`).
static AGAIN: AtomicUsize = AtomicUsize::new(0);

/// How long a report waits for the device before it is given up on.
pub(crate) const WAIT_NS: u64 = 1_000_000_000;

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
    #[cfg(all(feature = "ktest", target_arch = "x86_64"))]
    if crate::arch::user::turn() == 1 {
        return;
    }
    let Some((at, dev)) = find() else {
        return;
    };
    say(format_args!("page reporting at {at}"));
    DEVICE.with(|d| *d = Some(dev));
    PRESENT.store(true, Ordering::Release);
}

/// Whether the VM has a balloon device that takes reports.
#[cfg_attr(
    not(any(feature = "ktest", feature = "bench-cell")),
    allow(dead_code, reason = "used by in-kernel tests and the cell benchmarks")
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
pub fn report_if_due() {
    if PRESENT.load(Ordering::Relaxed)
        && memory::with_frames(|f| f.freed_since_report() >= THRESHOLD).unwrap_or(false)
    {
        let t0 = crate::cell::now_ns();
        reports(true, true);
        LONGEST_DUE_NS.fetch_max(crate::cell::now_ns() - t0, Ordering::Relaxed);
    }
}

/// CPU `cpu` is about to idle until `wake` (`None`: until woken), at
/// `now`: returns when it wakes at the latest (task 2.7 of
/// `park-idle-cells`, the periods of `rhizo_mm::quiet`). Once a period
/// ended, the blocks free over the whole of it are reported, whatever was
/// freed meanwhile (a block freed again is left out: being reused), one
/// report of at most [`REPORT_MAX`] blocks per look, the CPU looking for
/// work between two. Memory freed just before the VM goes quiet is given
/// back, and a cell freeing a page now and then holds back only the
/// blocks it frees. The idle loop adds at most one wake-up after the last
/// frame freed. Limit: if the CPU that answers for a period stays busy,
/// its report waits until any CPU looks. Called outside every lock.
pub fn idle(wake: Option<u64>, cpu: usize, now: impl FnOnce() -> u64) -> Option<u64> {
    if !PRESENT.load(Ordering::Relaxed) {
        return wake;
    }
    let now = now();
    match QUIET.with(|q| q.look(cpu, wake, now)) {
        Look::Wake(at) => return at,
        Look::Start => {}
        Look::Report => {
            if REPORTING.swap(true, Ordering::Acquire) {
                // Another CPU reports: still due, for its next look.
                return wake;
            }
            if own_paused() {
                // Still due, as above: nothing is taken or forgotten.
                REPORTING.store(false, Ordering::Release);
                return wake;
            }
            let t0 = crate::cell::now_ns();
            let sent = send(true);
            LONGEST_LOOK_NS.fetch_max(crate::cell::now_ns() - t0, Ordering::Relaxed);
            REPORTING.store(false, Ordering::Release);
            match sent {
                // Perhaps more: work first, then the next report.
                Some((n, room)) if n > 0 && n == room => return Some(now),
                // No room beyond what the kernel keeps, or no device: still
                // due, at the next look.
                Some((0, 0)) | None => return wake,
                Some(_) => QUIET.with(|q| q.reported()),
            }
        }
    }
    let started = memory::with_frames(|f| {
        let any = f.touched_any();
        if any {
            f.settle_aged();
        }
        any
    });
    match started {
        Some(true) => QUIET.with(|q| q.start(cpu, wake, now)),
        _ => wake,
    }
}

/// The longest look of [`idle`] with the device, and the longest report
/// [`report_if_due`] made, in nanoseconds.
#[cfg_attr(
    not(feature = "bench-cell"),
    allow(dead_code, reason = "printed by the cell benchmarks")
)]
pub fn longest_ns() -> (u64, u64) {
    (
        LONGEST_LOOK_NS.load(Ordering::Relaxed),
        LONGEST_DUE_NS.load(Ordering::Relaxed),
    )
}

/// Blocks reported since boot.
#[cfg_attr(
    not(any(feature = "ktest", feature = "bench-cell")),
    allow(dead_code, reason = "used by in-kernel tests and the cell benchmarks")
)]
pub fn reported() -> usize {
    REPORTED.load(Ordering::Relaxed)
}

/// Of the blocks reported since boot, those reported before
/// (design D2 of `report-what-stays-free`).
#[cfg(feature = "bench-cell")]
pub fn again() -> usize {
    AGAIN.load(Ordering::Relaxed)
}

/// Reports every free block touched since its last report, a report of at
/// most [`REPORT_MAX`] blocks at a time, and returns how many blocks it
/// reported: 0 without the device, or while another CPU reports.
#[cfg_attr(
    not(any(feature = "ktest", feature = "bench-cell")),
    allow(dead_code, reason = "used by in-kernel tests and the cell benchmarks")
)]
pub fn report() -> usize {
    reports(false, false)
}

/// Reports free blocks touched since their last report, those free over a
/// whole period only if `aged`, which then starts the next period; none
/// if it is the kernel's `own` report and those are [`paused`].
fn reports(aged: bool, own: bool) -> usize {
    if !PRESENT.load(Ordering::Acquire) {
        return 0;
    }
    while REPORTING.swap(true, Ordering::Acquire) {
        // While paused, the test's own call waits out a reporter that
        // only looks at the flag and lets go.
        if own || !own_paused() {
            return 0;
        }
        core::hint::spin_loop();
    }
    if own && own_paused() {
        REPORTING.store(false, Ordering::Release);
        return 0;
    }
    let mut total = 0;
    while let Some((n, _)) = send(aged).filter(|&(n, _)| n > 0) {
        total += n;
    }
    if aged {
        memory::with_frames(|f| f.settle_aged());
    }
    REPORTING.store(false, Ordering::Release);
    total
}

/// Whether the kernel's own reports are [`paused`], the caller holding
/// [`REPORTING`] (a test pauses them before it takes it once).
fn own_paused() -> bool {
    #[cfg(feature = "ktest")]
    return PAUSED.load(Ordering::Acquire);
    #[cfg(not(feature = "ktest"))]
    false
}

/// Runs `f` with no report of the kernel's own (as frames are freed, or
/// of a quiet VM) under way or starting on any CPU, so that the blocks a
/// test frees stay unreported until it takes them; [`report`] still
/// reports. Nothing is marked or forgotten meanwhile: blocks freed stay
/// touched and a due report stays due, so they are reported after. Does
/// not nest. For in-kernel tests only.
#[cfg(feature = "ktest")]
pub fn paused<R>(f: impl FnOnce() -> R) -> R {
    struct Pause;
    impl Drop for Pause {
        fn drop(&mut self) {
            PAUSED.store(false, Ordering::Release);
        }
    }
    assert!(
        !PAUSED.swap(true, Ordering::AcqRel),
        "reports already paused"
    );
    let _pause = Pause;
    // One under way ends first; any later one sees the flag.
    while REPORTING.swap(true, Ordering::Acquire) {
        core::hint::spin_loop();
    }
    REPORTING.store(false, Ordering::Release);
    f()
}

/// Sends one report of free blocks touched since their last report, those
/// free over a whole period only if `aged`, the caller holding
/// [`REPORTING`]: returns how many it sent and how many it had room for,
/// or `None` if the device does not answer.
fn send(aged: bool) -> Option<(usize, usize)> {
    let mut blocks = [0u64; REPORT_MAX];
    let (n, room) = take_out(aged, &mut blocks);
    if n == 0 {
        return Some((0, room));
    }
    let used = DEVICE.with(|d| {
        d.as_mut()
            .is_some_and(|d| d.report(&blocks[..n], &mut give_up()))
    });
    if !used {
        // The device may still discard them: they stay out of the
        // allocator, and nothing more is reported.
        PRESENT.store(false, Ordering::Release);
        // Never back: nobody waits for them.
        memory::with_frames(|_| {
            memory::OUT.fetch_sub(frames(n), Ordering::Release);
            memory::ROUNDS.fetch_add(1, Ordering::Release);
        });
        say(format_args!(
            "no answer in {WAIT_NS} ns: {n} blocks kept out, reporting stops"
        ));
        return None;
    }
    let again = give_back(&blocks[..n], true);
    #[cfg(feature = "ktest")]
    {
        let n = REPORTS.fetch_add(1, Ordering::Relaxed);
        let t = crate::cell::now_ns();
        LAST[n % LAST.len()].each_ref()[0].store(t, Ordering::Relaxed);
        LAST[n % LAST.len()].each_ref()[1].store(blocks[0], Ordering::Relaxed);
    }
    REPORTED.fetch_add(n, Ordering::Relaxed);
    AGAIN.fetch_add(again, Ordering::Relaxed);
    Some((n, room))
}

/// Takes free blocks out of the allocator for a report, those free over a
/// whole period only if `aged`, leaving it [`ROOM`] beyond what it keeps;
/// returns how many, and how many it had room for. They count in
/// [`memory::OUT`] from the same step: whoever finds the allocator short
/// meanwhile waits for them.
fn take_out(aged: bool, blocks: &mut [u64; REPORT_MAX]) -> (usize, usize) {
    memory::with_frames(|f| {
        let spare = (f.free_frames() as u64).saturating_sub(memory::kept_frames(f) + ROOM);
        let room = (spare / BLOCK_FRAMES as u64).min(REPORT_MAX as u64) as usize;
        let n = match aged {
            true => f.take_aged(&mut blocks[..room]),
            false => f.take_reportable(&mut blocks[..room]),
        };
        memory::OUT.fetch_add(frames(n), Ordering::Release);
        (n, room)
    })
    .unwrap_or((0, 0))
}

/// Gives blocks the device has read back to the allocator, out of
/// [`memory::OUT`] in the same step, which ends a round
/// ([`memory::ROUNDS`]); if the host `used` them, notes that it did and
/// returns how many it had been given before.
fn give_back(blocks: &[u64], used: bool) -> usize {
    memory::with_frames(|f| {
        let mut again = 0;
        for &at in blocks {
            f.return_reported(at);
            again += usize::from(used && f.note_reported(at));
        }
        memory::OUT.fetch_sub(frames(blocks.len()), Ordering::Release);
        memory::ROUNDS.fetch_add(1, Ordering::Release);
        again
    })
    .unwrap_or(0)
}

/// The frames of `n` blocks.
fn frames(n: usize) -> u64 {
    (n * BLOCK_FRAMES) as u64
}

/// Holds the free blocks a report would take out of the allocator, as it
/// does, then tells `held` how many frames; gives them back in `rounds`
/// rounds `hold_ns` apart, the others still out, as a report's rounds.
#[cfg(feature = "ktest")]
pub fn hold_as_reported(rounds: usize, hold_ns: u64, held: impl FnOnce(u64)) {
    let mut out = alloc::vec::Vec::with_capacity(16 * REPORT_MAX);
    let mut blocks = [0u64; REPORT_MAX];
    loop {
        let (n, _) = take_out(false, &mut blocks);
        out.extend_from_slice(&blocks[..n]);
        if n < REPORT_MAX {
            break;
        }
    }
    held(frames(out.len()));
    for round in out.chunks(out.len().div_ceil(rounds).max(1)) {
        let t0 = crate::cell::now_ns();
        while crate::cell::now_ns() - t0 < hold_ns {
            core::hint::spin_loop();
        }
        give_back(round, false);
    }
}

/// The work of one report of `n` blocks without the device, for
/// `cell.report_insns` (task 3.2 of `park-idle-cells`): frees `n` large
/// pages, so at least `n` blocks are reportable, then takes `n` of them
/// out and gives them back, as a report does around the device. Leaves
/// out the queue and the device's exit. The blocks it takes are not
/// reported to the host. Returns `false` if `n` large pages were not
/// free.
#[cfg(feature = "bench-cell")]
pub fn report_work(n: usize) -> bool {
    let mut blocks = [0u64; REPORT_MAX];
    let n = n.min(REPORT_MAX);
    let freed = memory::with_frames(|f| {
        let pages: alloc::vec::Vec<u64> = (0..n).map_while(|_| f.alloc_large()).collect();
        for &at in &pages {
            f.free_contiguous(at, BLOCK_FRAMES);
        }
        pages.len()
    });
    if freed != Some(n) {
        return false;
    }
    let taken = memory::with_frames(|f| {
        let taken = f.take_reportable(&mut blocks[..n]);
        memory::OUT.fetch_add(frames(taken), Ordering::Release);
        taken
    })
    .unwrap_or(0);
    give_back(&blocks[..taken], false);
    taken == n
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
                let transport = pci::Transport::new(c, n, r.notify.1, r.notify_multiplier, d);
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
