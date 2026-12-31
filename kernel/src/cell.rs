//! Running cells: spawn from static executables, schedule them on every CPU
//! (the threads of one cell on several CPUs at once: [`Gang`]) until they
//! exit, fault or are killed, then return every frame (specs `cells`,
//! `linux-abi`, `scheduling`, `threads` and `multi-core`).

use crate::arch::console::BootConsole;
use crate::arch::cpu::CpuTlb;
use crate::arch::irq;
use crate::arch::platform::Format;
use crate::arch::timer::{self, Counter};
use crate::arch::user::{self, Trap, UserFault};
use crate::cost;
use crate::memory::{self, DirectMap};
use crate::prof::{self, Count, Ready};
use crate::sync::Global;
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use rhizo_abi::{Abi, Context, ExecError, FilePages, Outcome, PageCache, Services, own_copy};
use rhizo_cell::elf::{ElfError, Image};
use rhizo_cell::images::{self, Images};
use rhizo_cell::memory::{Paged, Pager};
use rhizo_cell::quota::{CopyRoom, Meter, Metered, Own, Quota};
use rhizo_cell::space::{self, Frames, WxRanges};
use rhizo_cell::threads::Wait;
use rhizo_cell::{Cell, FpState, Registers};
use rhizo_core::random::{self, Batched, Generator};
use rhizo_core::smp::MAX_CPUS;
use rhizo_fs::{Files as _, Fs, Tables};
use rhizo_hal::{Console, CycleCounter, Tlb};
use rhizo_mm::paging::{PageFlags, PageSize, PageTable};
use rhizo_mm::{FRAME_SIZE, LARGE_PAGE_SIZE};
use rhizo_net::Net;
use rhizo_prof::Part;
use rhizo_sched::{
    Fair, GAP_NS, Gangs, IdleTimer, Keyed, SLICE_NS, Scheduler, TagPool, slice_start,
};
use rhizo_snapshot::{Data, Page, Snapshot};

mod accel;
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
mod agent;
mod asks;
mod barrier;
#[cfg(feature = "bench-cell")]
mod bench;
mod budgets;
mod changes;
mod children;
mod cpu;
#[cfg(feature = "ktest")]
mod crews;
mod fault;
mod files;
mod fp;
mod frames;
mod gang;
mod handles;
mod held;
mod host;
mod image;
#[cfg(any(feature = "ktest", feature = "control"))]
mod inbound;
mod leaving;
mod live;
mod load;
mod modules;
mod ops;
#[cfg(any(feature = "ktest", feature = "control"))]
mod pace;
mod pages;
mod park;
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
mod pause;
mod publish;
mod saves;
mod sched;
mod services;
mod shares;
mod signals;
mod slice;
#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
pub use slice::RESTED;
mod snapshot;
mod sockets;
#[cfg(any(feature = "ktest", feature = "bench-cell", feature = "control"))]
mod start;
mod stopped;
mod transfer;
pub use saves::Saved;
#[cfg(any(feature = "ktest", feature = "control"))]
pub use transfer::Stream;
#[cfg(any(feature = "ktest", feature = "control"))]
mod outside;
mod tree;
#[cfg(any(feature = "ktest", feature = "control"))]
mod usage;
mod views;
mod volumes;
mod walks;

#[cfg(any(feature = "ktest", feature = "control"))]
pub use accel::AccelBind;
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub use accel::{FAKE_MODEL, hosted_model};
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub use agent::*;
#[cfg(feature = "ktest")]
pub use asks::last_look;
use asks::{ASKED, asked};
#[cfg(feature = "control")]
pub use asks::{wire_egress, wire_limits};
#[cfg(feature = "ktest")]
pub use barrier::domain_changes;
#[cfg(feature = "bench-cell")]
pub use bench::*;
#[cfg(feature = "control")]
pub use budgets::deadline_due;
#[cfg(feature = "ktest")]
pub use budgets::{DRAGGED, charged, drag_work_for, next_deadline};
#[cfg(feature = "ktest")]
pub(crate) use changes::hold_past_limit;
use changes::*;
#[cfg(feature = "control")]
pub(crate) use changes::{exported, hold, recorded_handles};
#[cfg(feature = "ktest")]
pub(crate) use children::PAUSE_NS;
use cpu::seen;
#[cfg(feature = "ktest")]
pub use crews::{
    a_crew_counts_before_it_relies_on_a_look, a_crew_forks_and_ends_on_every_cpu,
    a_crew_pays_for_its_copies, a_lead_and_its_limits, a_lead_is_captured_once,
    a_leads_limit_moves_beside_its_processes,
};
use fault::*;
#[cfg(feature = "ktest")]
pub use fault::{
    counts_follow_writes, groups_stop_at_the_low_mark, meter_balances_through_splits,
    writes_a_running_page,
};
pub use files::*;
use fp::*;
#[cfg(feature = "ktest")]
pub use frames::KernelFrames;
use frames::*;
#[cfg(feature = "ktest")]
pub use frames::{cell_frames, shared_runs_agree, split_a_page_alone};
use gang::*;
#[cfg(feature = "ktest")]
pub use handles::input_waits;
use handles::*;
pub use host::*;
pub(crate) use image::*;
#[cfg(any(feature = "ktest", feature = "control"))]
pub use inbound::{Inbound, Refusal};
#[cfg(feature = "control")]
pub use live::Short;
use live::*;
#[cfg(any(feature = "ktest", feature = "control"))]
pub use load::Loaded;
pub use load::{Load, Members};
#[cfg(any(feature = "ktest", feature = "control"))]
pub use pace::{frame_waits, read_frames};
pub use pages::*;
#[cfg(feature = "ktest")]
pub use park::look_from_here;
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub use pause::*;
pub use publish::*;
use sched::*;
#[cfg(feature = "control")]
pub use services::Captured;
pub use services::set_time;
use services::*;
#[cfg(feature = "ktest")]
pub use services::{CALL_TURN_NS, PROMISES, captured, print_said};
#[cfg(any(feature = "control", feature = "ktest"))]
pub use signals::Posted;
use slice::*;
pub use snapshot::*;
pub use sockets::*;
#[cfg(any(feature = "ktest", feature = "bench-cell", feature = "control"))]
pub use start::Start;
#[cfg(feature = "ktest")]
pub use stopped::REFUSED_TABLES;
use stopped::*;
#[cfg(feature = "ktest")]
pub use tree::reserved;
#[cfg(any(feature = "ktest", feature = "control"))]
pub use usage::{Asked, Usages};
#[cfg(feature = "control")]
pub use usage::{Kept, PART_NS};
#[cfg(feature = "ktest")]
pub use views::set_last_view;
use views::*;
#[cfg(any(feature = "ktest", feature = "control", feature = "bench-cell"))]
pub use volumes::Binds;
#[cfg(not(any(feature = "ktest", feature = "control", feature = "bench-cell")))]
use volumes::Binds;
#[cfg(any(feature = "ktest", feature = "control"))]
pub use volumes::VolumeBind;
pub use volumes::abandon_volume_request;
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub use volumes::detach_volume;
use volumes::disk_looked;
#[cfg(feature = "control")]
pub use volumes::{
    Commits, Made, commits_durable, is_volume, record_durable, volume_attached, volume_news,
    volumes_known, volumes_made,
};
#[cfg(any(feature = "ktest", feature = "bench-cell", feature = "control"))]
pub use volumes::{VolumeError, volume_result};
#[cfg(feature = "ktest")]
pub use volumes::{hold_volume_sends, volume_asked, volume_number, volumes_served};
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub use volumes::{volume_commits, volumes_change};
use walks::Walks;
#[cfg(feature = "ktest")]
pub use walks::{PART_CELLS, WALK_NS};

/// How long a snapshot transfer through the network card may take for each
/// [`TRANSFER_STEP`] bytes, to connect and to end (design D2 of
/// `scoped-transfers`): it holds the control loop.
const TRANSFER_STALL_NS: u64 = 10_000_000_000;
const TRANSFER_STEP: usize = 1 << 20;

/// Why a snapshot transfer through the network card failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    /// The sockets said so (no card or address: `NetUnreach`).
    Net(rhizo_net::Error),
    /// The host closed before sending every byte.
    Short,
    /// Fewer than [`TRANSFER_STEP`] bytes moved in [`TRANSFER_STALL_NS`].
    Stalled,
    /// The bytes that came are no snapshot, or do not fit.
    File(rhizo_snapshot::FormatError),
    /// They are no bundle, or do not fit.
    Bundle(rhizo_snapshot::bundle::BundleError),
    /// It was [ended](Stream::end).
    Cut,
    /// The file is not the one its checksum was taken of: its end did not
    /// leave.
    Changed,
}

/// How a cell ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// It called `exit` or `exit_group` with this status.
    Exit(i32),
    /// It raised an exception and was killed.
    Fault,
    /// The kernel ended it (`Host::kill`).
    Killed,
    /// It was suspended into a snapshot (`Host::suspend`).
    Suspended,
    /// It used up its CPU time quota (spec `isolation`).
    OutOfCpu,
    /// A signal's default action ended it (change `add-signals`, design
    /// D7): its number, 1 to 64. An `i32` as in `Exit`: with the two the
    /// same, the scheduler's paths count fewer instructions than with a
    /// `u8` (`cell.switch_insns`).
    Signal(i32),
}

/// The next identifier of a cell or a domain, which share one space.
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
/// Where the host stops getting identifiers for cells. The rest is for what
/// cannot be refused, the domains of cells promoted as their parents end
/// (change `refuse-to-reuse-ids`). It holds twice the cells there can be:
/// with no new cell and no move each live cell is promoted once at most,
/// and never the parent that ends, so fewer than `CELLS_MAX`; and each CPU
/// can be past the check with one identifier still to take.
const CELL_IDS: u32 = u32::MAX - 2 * rhizo_cap::limits::CELLS_MAX;
const _: () = assert!(MAX_CPUS < rhizo_cap::limits::CELLS_MAX as usize);
/// Where they stop for what a cell asks for (children, modules, moves to a
/// root), so that no cell leaves the host without. A domain gets a part of
/// what is left before it ([`Host::taking_id`]).
const ASKED_IDS: u32 = 1 << 31;
/// Whether the operator was told that three quarters of those are used.
static ASKED_TOLD: AtomicBool = AtomicBool::new(false);

/// Whether fewer than `limit` identifiers were given.
fn ids_below(limit: u32) -> bool {
    NEXT_ID.load(Ordering::Relaxed) < limit
}

/// An identifier no cell or domain had in this boot; `None` once they run
/// out. They key claims, grants, sockets and what a domain shares, so one
/// used twice would give a cell what was another's.
fn new_id() -> Option<u32> {
    ids_below(CELL_IDS).then(|| NEXT_ID.fetch_add(1, Ordering::Relaxed))
}

/// How many identifiers were given, and one.
#[cfg(feature = "ktest")]
pub fn next_id() -> u32 {
    NEXT_ID.load(Ordering::Relaxed)
}

/// Makes `next` the next identifier, as if nobody was told yet that they run
/// out; returns what it was.
#[cfg(feature = "ktest")]
pub fn set_next_id(next: u32) -> u32 {
    ASKED_TOLD.store(false, Ordering::Relaxed);
    NEXT_ID.swap(next, Ordering::Relaxed)
}
/// The kernel's generator, seeded from the hardware by [`init`]: each cell
/// splits its own off it (design D2 of `add-crypto-random`).
static RANDOM: Global<Batched> = Global::new(Batched::new(Generator::from_key([0; 32])));
/// Whether [`RANDOM`] was seeded from the hardware.
static RANDOM_STRONG: AtomicBool = AtomicBool::new(false);

/// Fills `out` from the kernel's generator (after [`init`]); `false` if it
/// was not seeded from the hardware, so `out` is predictable.
pub fn random_bytes(out: &mut [u8]) -> bool {
    RANDOM.with(|g| g.fill(out));
    RANDOM_STRONG.load(Ordering::Relaxed)
}
/// The network card's address last reported on the console (0: none).
static WIRE_ADDR: AtomicU32 = AtomicU32::new(0);
/// Shortest time between two polls of the network card while cells run.
const WIRE_PERIOD_NS: u64 = 20_000;
/// The address-space tags of every cell (made by [`init`]): one pool for the
/// machine, as its TLBs are, whatever host a cell belongs to (change
/// `one-tag-pool`).
static TAGS: Global<TagPool> = Global::new(TagPool::NONE);

/// Gives back the tag of a cell that ended or never ran (0: it had none).
fn free_tag(tag: u16) {
    if tag != 0 {
        TAGS.with(|t| t.free(tag));
    }
}

/// Sets up preemption and address-space tags on the boot CPU, then starts
/// the other CPUs, at most `smp` in all (spec `multi-core`), and turns KPTI
/// on where the CPU needs it, or always in the test build so every test
/// runs with it (spec `isolation`, design D1 of `add-kpti`); returns how
/// many CPUs are online. `clear_buffers`: clear the CPU's buffers even if
/// it leaks them and does not show that it can (design D5 of
/// `contain-speculation`). Call once, before any [`Host`].
pub fn init(smp: Option<u16>, clear_buffers: bool) -> usize {
    crate::heap::window::init();
    frames::init_refs();
    let (generator, strong) =
        random::seeded(&mut crate::arch::random::HardwareEntropy, Counter.cycles());
    RANDOM.with(|g| *g = Batched::new(generator));
    RANDOM_STRONG.store(strong, Ordering::Relaxed);
    if !strong {
        use core::fmt::Write;
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(&mut BootConsole),
            "rhizo: no hardware random source: getrandom is predictable"
        );
    }
    irq::init(SLICE_NS);
    let tags = TagPool::new(user::init_tags());
    TAGS.with(|t| *t = tags);
    let mut missing = crate::arch::speculation::init_cpu();
    if missing.clearing && clear_buffers {
        user::set_clearing(true);
        missing.clearing = false;
        use core::fmt::Write;
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(&mut BootConsole),
            "{}",
            rhizo_core::speculation::FORCED
        );
    }
    if missing.any() {
        use core::fmt::Write;
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(&mut BootConsole),
            "{}{missing}{}",
            rhizo_core::speculation::REPORT,
            missing.remedy()
        );
    }
    // The network card comes up once, at boot, rather than with the first
    // host: what it allocates is never charged to a cell or a test.
    let mut seed = [0; 8];
    // The parked records' key secret, from the kernel's generator (finding
    // S15: keys cannot be guessed without it).
    let mut secret = [0u8; 16];
    RANDOM.with(|g| {
        g.fill(&mut seed);
        g.fill(&mut secret);
    });
    with_net(|net| {
        // Parked connections re-attach only in this boot (design D2 of
        // `keep-tcp-across-suspend`).
        net.set_boot(Counter.cycles());
        let word = |i: usize| u64::from_le_bytes(secret[i..i + 8].try_into().unwrap_or_default());
        net.set_secret([word(0), word(8)]);
        net.channels_mut()
            .set_memory(sockets::queue_may_take, crate::memory::release_within);
        crate::wire::init(net, now_ns(), u64::from_le_bytes(seed));
    });
    crate::balloon::init();
    let cpus = crate::smp::start(smp);
    user::init_kpti(cpus);
    user::set_kpti(cfg!(feature = "ktest") || user::kpti_needed());
    cpus
}

/// Monotonic time in nanoseconds since boot (0 if the counter frequency is
/// unknown).
pub(crate) fn now_ns() -> u64 {
    timer::cycles_to_ns(Counter.cycles()).unwrap_or(0)
}

/// Waits about `ns` nanoseconds on this CPU's timer, as an idle CPU waits,
/// and returns how long the wait lasted by the counter (spec `multi-core`,
/// the same time on every CPU). A secondary CPU stops its tick again
/// afterwards, as it idles between runs. Runs on any CPU through
/// `smp::post`.
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub fn timed_wait(ns: u64) -> u64 {
    let t0 = Counter.cycles();
    irq::wait_ns(ns);
    let took = timer::cycles_to_ns(Counter.cycles() - t0).unwrap_or(0);
    if crate::arch::cpu::index() != 0 {
        irq::stop_tick();
    }
    took
}

/// Spawns and runs one cell to its end, echoing its output to the console;
/// returns how it ended and what it printed (including a fault report).
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn run(image: &'static [u8], argv: &[&[u8]]) -> Result<(Ending, Vec<u8>), ElfError> {
    let mut host = Host::new();
    let id = host.spawn(image, argv, true, true)?;
    host.run(|_| false);
    let done = host
        .finished
        .pop()
        .filter(|f| f.id == id)
        .expect("the cell ended");
    Ok((done.ending, done.output))
}

include!(concat!(env!("OUT_DIR"), "/cells.rs"));
