//! The disk (design D3 of `add-volumes`): the first virtio disk that can
//! flush, looked for when [`blocks`] is first asked, among the virtio-mmio
//! transports the platform lists, else on PCI bus 0. The cell host polls it
//! while requests are in flight; nothing waits for it.

use crate::arch::console::BootConsole;
use crate::arch::platform::{self, Mmio};
use crate::memory::{self, DirectMap};
use crate::sync::Global;
use alloc::format;
use alloc::string::String;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};
use rhizo_hal::ConsoleWriter;
use rhizo_virtio::blk::{Done, FRAMES, Op, REQUESTS, Refused, Tag, VirtioBlk};
use rhizo_virtio::{BLOCK_DEVICE, ProbeError, pci};

type Device = VirtioBlk<Mmio, DirectMap>;

/// Takes a finished request and the number it was submitted with. It runs
/// under the disk's lock: of this module it may call [`look`] only.
pub type Receiver = fn(&Done<'_, DirectMap>, u64);

struct Disk {
    searched: bool,
    device: Option<Device>,
    /// When each request in flight was started, who takes its answer, and
    /// the number to give with it.
    sent: [Option<(u64, Receiver, u64)>; REQUESTS],
}

static DISK: Global<Disk> = Global::new(Disk {
    searched: false,
    device: None,
    sent: [None; REQUESTS],
});
/// Whether the host is to poll: all a poll reads otherwise.
static BUSY: AtomicBool = AtomicBool::new(false);
/// Whether the boot CPU may be about to wait, or waiting, and was not woken
/// since it said so.
static BOOT_WAITS: AtomicBool = AtomicBool::new(false);

/// Whether what the disk finished stays with it ([`hold_answers`]).
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
static HELD: AtomicBool = AtomicBool::new(false);

/// Whether the next flush handed over failed ([`fail_flush`]).
#[cfg(feature = "ktest")]
static FAILS: AtomicBool = AtomicBool::new(false);

/// How long the disk has to answer a request before it is given up.
const REQUEST_NS: u64 = 30_000_000_000;
/// How long it has to answer while it is brought up.
const PROBE_NS: u64 = 1_000_000_000;

/// As for the balloon: by the clock, or after 2^28 looks at the device if
/// the clock's frequency is unknown.
fn give_up() -> impl FnMut() -> bool {
    let start = crate::cell::now_ns();
    let mut looks = 0u32;
    move || {
        looks += 1;
        crate::cell::now_ns().saturating_sub(start) >= PROBE_NS || looks >= 1 << 28
    }
}

pub fn say(what: core::fmt::Arguments) {
    let _ = writeln!(ConsoleWriter(&mut BootConsole), "disk: {what}");
}

/// The size of the disk in blocks, `None` without one. The first call
/// looks for it; one that finds no memory for its buffers looks again.
pub fn blocks() -> Option<u64> {
    DISK.with(|d| {
        if !d.searched {
            let run = memory::with_frames(|f| f.alloc_contiguous(FRAMES)).flatten()?;
            d.searched = true;
            match find(run) {
                Some((at, device)) => {
                    say(format_args!("{} blocks at {at}", device.blocks()));
                    d.device = Some(device);
                }
                None => {
                    memory::with_frames(|f| f.free_contiguous(run, FRAMES));
                }
            }
        }
        d.device.as_ref().map(Device::blocks)
    })
}

/// Starts `op` on the disk [`blocks`] found; `to` takes the answer with
/// `number`, under the tag returned. The boot CPU looks for the answer
/// soon.
pub fn submit(op: Op<'_>, to: Receiver, number: u64) -> Result<Tag, Refused> {
    let tag = DISK.with(|d| {
        let tag = d.device.as_mut().ok_or(Refused::Lost)?.submit(op)?;
        d.sent[tag] = Some((crate::cell::now_ns(), to, number));
        Ok(tag)
    })?;
    look();
    Ok(tag)
}

/// Makes the boot CPU [`poll`] soon, for what this CPU published before: a
/// request in flight, or a change to a volume.
///
/// No wake-up is lost: this CPU stores [`BUSY`] and then reads
/// [`BOOT_WAITS`]; the boot CPU stores [`BOOT_WAITS`] and then reads
/// [`BUSY`] ([`busy_before_waiting`]). In the one order of these four
/// (`SeqCst`: an acquire load may pass a release store before it), one of
/// the two reads comes last and sees the other's store. Either the boot CPU
/// polls before it waits, after this CPU published; or this CPU interrupts
/// it, and an interrupt that comes before the wait stays pending, as the
/// kernel masks them, and ends it at once.
pub fn look() {
    BUSY.store(true, Ordering::SeqCst);
    if BOOT_WAITS.load(Ordering::SeqCst)
        && crate::arch::cpu::index() != 0
        && BOOT_WAITS.swap(false, Ordering::SeqCst)
    {
        crate::smp::wake(0);
    }
}

/// Whether the host is to [`poll`]: requests are in flight, the last poll
/// handed over what there was, or a CPU asked for it ([`look`]). The host's
/// run then looks at its stop condition before it waits for anything else.
#[inline(always)]
pub fn busy() -> bool {
    BUSY.load(Ordering::Relaxed)
}

/// [`busy`], for the boot CPU before it waits: from here on a [`look`] on
/// another CPU interrupts it.
pub fn busy_before_waiting() -> bool {
    BOOT_WAITS.store(true, Ordering::SeqCst);
    BUSY.load(Ordering::SeqCst)
}

/// Leaves what the disk finishes unread while `hold`, as one that does not
/// answer (tests and benchmarks).
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub fn hold_answers(hold: bool) {
    HELD.store(hold, Ordering::Relaxed);
}

/// Hands the next flush over as failed, whatever the disk says of it
/// (tests).
#[cfg(feature = "ktest")]
pub fn fail_flush() {
    FAILS.store(true, Ordering::Relaxed);
}

/// Hands over what the disk finished.
pub fn poll(now_ns: u64) {
    // First, so that a `look` during the poll counts for the next one.
    BUSY.store(false, Ordering::SeqCst);
    DISK.with(|d| {
        let Some(device) = &mut d.device else {
            return;
        };
        let asked = d.sent.iter().any(Option::is_some);
        #[cfg(any(feature = "ktest", feature = "bench-cell"))]
        let held = HELD.load(Ordering::Relaxed);
        #[cfg(not(any(feature = "ktest", feature = "bench-cell")))]
        let held = false;
        if !held {
            hand_over(device, &mut d.sent);
        }
        let late = |&(at, ..): &(u64, Receiver, u64)| now_ns.saturating_sub(at) >= REQUEST_NS;
        if d.sent.iter().flatten().any(late) {
            say(format_args!("no answer in {REQUEST_NS} ns: given up"));
            device.lose();
            hand_over(device, &mut d.sent);
        }
        if asked {
            BUSY.store(true, Ordering::SeqCst);
        }
    });
}

fn hand_over(device: &mut Device, sent: &mut [Option<(u64, Receiver, u64)>; REQUESTS]) {
    #[cfg_attr(not(feature = "ktest"), expect(unused_mut, reason = "for tests"))]
    while let Some(mut done) = device.poll() {
        #[cfg(feature = "ktest")]
        (done.ok &= !(done.flush && FAILS.swap(false, Ordering::Relaxed)));
        if let Some((_, to, number)) = sent[done.tag].take() {
            to(&done, number);
        }
    }
}

/// The first disk that comes up, with its buffers in `run`; on `None` no
/// device knows of `run`.
fn find(run: u64) -> Option<(String, Device)> {
    let mut found = None;
    platform::for_each_virtio_mmio(|base| {
        if found.is_some() {
            return;
        }
        match VirtioBlk::probe(Mmio::new(base), DirectMap, run, &mut give_up()) {
            Ok(d) => found = Some((format!("virtio-mmio {base:#x}"), d)),
            Err(ProbeError::Other(_)) => {}
            Err(e) => say(format_args!("virtio-mmio at {base:#x}: {e:?}")),
        }
    });
    found.or_else(|| pci_disk(run))
}

/// The first disk on PCI bus 0 (function 0 of each device).
fn pci_disk(run: u64) -> Option<(String, Device)> {
    let ecam = platform::pci_ecam()?;
    // The network card took its addresses from the start of the window at
    // boot: the disk's come from its second half.
    let mut window = platform::pci_window().map(|w| pci::Window {
        next: w.next + (w.end - w.next) / 2,
        ..w
    });
    let regs = |(at, len)| {
        if !platform::late_device(at) {
            return Err(format!("registers at {at:#x}, which cells do not map"));
        }
        platform::map_device(at, len)
            .map(|()| Mmio::new(at))
            .map_err(|e| format!("{e:?}"))
    };
    for device in 0..32u64 {
        let mut config = match regs((ecam + (device << 15), pci::FUNCTION_BYTES)) {
            Ok(config) => config,
            Err(e) => {
                say(format_args!("PCI bus 0: {e}"));
                return None;
            }
        };
        let probed = match pci::regions(&mut config, BLOCK_DEVICE, window.as_mut()) {
            Ok(None) => continue,
            Ok(Some(r)) => match (regs(r.common), regs(r.notify), regs(r.device)) {
                (Ok(c), Ok(n), Ok(d)) => {
                    let transport = pci::Transport::new(c, n, r.notify.1, r.notify_multiplier, d);
                    VirtioBlk::probe_pci(transport, DirectMap, run, &mut give_up())
                        .map_err(|e| format!("{e:?}"))
                }
                (Err(e), ..) | (_, Err(e), _) | (.., Err(e)) => Err(e),
            },
            Err(e) => Err(format!("{e:?}")),
        };
        match probed {
            Ok(d) => return Some((format!("virtio-pci 00:{device:02x}.0"), d)),
            Err(e) => say(format_args!("virtio-pci 00:{device:02x}.0: {e}")),
        }
    }
    None
}
