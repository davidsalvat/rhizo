//! Architecture-neutral in-kernel tests, run by `cargo xtask test` inside a
//! VM. Architecture-specific ones live in `arch/<cpu>/tests.rs`.
//!
//! Each area of the kernel has its file here, which lists its tests in its
//! own `ALL`, in execution order: a new test touches its area's file only.
//! The suite runs the areas in the order of [`AREAS`]. A test that takes 3
//! seconds or more on AArch64 (on 1 CPU plus on 4) has its cost there, in
//! tenths of a second (`ktest_case!(name, 120)`), so `RHIZO_SHARDS` splits
//! the suite evenly (change `shard-kernel-tests`).

use crate::arch;
use crate::cell::{Binds, Ending, Host, Pause, Resume};
use crate::memory::{self, DirectMap};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::alloc::Layout;
use rhizo_core::ktest::TestCase;
use rhizo_core::ktest_case;
use rhizo_hal::{Console, CycleCounter, PhysicalMemory};
use rhizo_snapshot::{FormatError, Snapshot};

use rhizo_mm::FRAME_SIZE;
use rhizo_mm::heap::TRIM_AT;
use rhizo_mm::paging::PageFlags;

mod accel;
mod boot;
mod budgets;
mod cells;
mod collusion;
mod cpu;
mod cpython;
mod density;
mod disk;
mod dynamic;
mod files;
mod fork;
mod handles;
mod hierarchy;
mod hostile;
mod images;
mod isolation;
mod jit;
mod leaks;
mod libc;
mod micropython;
mod mm;
mod modules;
mod net;
#[cfg(feature = "node")]
mod node;
#[cfg(feature = "packages")]
mod packages;
mod prof;
mod quotas;
mod shares;
mod sharing;
mod signals;
mod smp;
mod snapshots;
mod speculation;
mod stack;
mod threads;
mod views;
mod volumes;
mod wasm;

use boot::*;
pub(crate) use cells::run_expected;
use cells::*;
pub(crate) use cpu::cpu_view;
use density::*;
use fork::*;
use threads::*;

/// The areas of the suite, in the order they run.
const AREAS: &[&[TestCase]] = &[dynamic::ALL];

/// The regular suite: the tests of every area, area after area. In the
/// Node.js and package builds it is compiled but not run (it runs in the
/// plain `ktest` build).
#[cfg_attr(
    any(feature = "node", feature = "packages"),
    allow(dead_code, reason = "the suite runs in the regular `ktest` build")
)]
static SUITE: [TestCase; count(AREAS)] = concat(AREAS);

#[cfg(not(any(feature = "node", feature = "packages")))]
/// Every in-kernel test case, in execution order.
pub static ALL: &[TestCase] = &SUITE;

/// The Node.js tests (change `add-node-workload`), alone in the kernel
/// built with Node.js embedded, whose VM has the memory it needs.
#[cfg(feature = "node")]
pub static ALL: &[TestCase] = node::ALL;

/// The package tests (change `add-pip-packages`), alone in the kernel
/// built with the packages embedded, whose VM has the memory they need.
#[cfg(feature = "packages")]
pub static ALL: &[TestCase] = packages::ALL;

/// How many test cases `areas` hold in all.
const fn count(areas: &[&[TestCase]]) -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < areas.len() {
        n += areas[i].len();
        i += 1;
    }
    n
}

/// The test cases of `areas`, area after area, each in its order.
const fn concat<const N: usize>(areas: &[&[TestCase]]) -> [TestCase; N] {
    let mut all = [areas[0][0]; N];
    let mut n = 0;
    let mut i = 0;
    while i < areas.len() {
        let mut j = 0;
        while j < areas[i].len() {
            all[n] = areas[i][j];
            n += 1;
            j += 1;
        }
        i += 1;
    }
    all
}

/// Builds a harness self-check: one passing case, then the case the harness
/// must catch. A self-check proves the harness, not the suite (which runs on
/// its own), so it stays short however long the suite grows.
macro_rules! self_check {
    ($extra:path) => {
        &[ktest_case!(console_output_works), ktest_case!($extra)]
    };
}

/// The harness self-checks, by the name `selfcheck=NAME` gives at boot
/// (spec `kernel-testing`): each proves that one kind of failure ends the
/// run and is reported, so the test build runs one instead of its suite.
static SELF_CHECKS: &[(&str, &[TestCase])] = &[
    // A test that panics.
    ("should-panic", self_check!(deliberate_panic)),
    // A test that never finishes.
    ("hang", self_check!(hang_forever)),
    // A write to address 0 must be reported as a page fault.
    ("page-fault", self_check!(write_to_null)),
    // Stack exhaustion must be reported as a double fault.
    ("stack-overflow", self_check!(overflow_the_stack)),
    // An invalid instruction must be reported.
    ("invalid-opcode", self_check!(execute_invalid_opcode)),
    // An impossible allocation must panic with its size.
    ("oom", self_check!(allocate_too_much)),
    // The kernel reading a user page must fault (SMAP, PAN).
    ("user-read", self_check!(kernel_reads_a_user_page)),
    // The kernel executing a user page must fault (SMEP, PXN).
    ("user-exec", self_check!(kernel_executes_a_user_page)),
    // Not a failure: a hostile test that needs CPUs without SMAP.
    #[cfg(target_arch = "x86_64")]
    (
        "no-smap",
        self_check!(leaks::a_cell_has_no_descriptor_table_without_smap),
    ),
];

/// The test cases this boot runs: the self-check `selfcheck=NAME` of the
/// command line `cmdline` (NUL-padded) names, otherwise [`ALL`]. An unknown
/// name fails the run.
pub fn chosen(cmdline: &[u8]) -> &'static [TestCase] {
    let Some(name) = rhizo_core::options::self_check(cmdline) else {
        return ALL;
    };
    match SELF_CHECKS.iter().find(|(n, _)| n.as_bytes() == name) {
        Some(&(_, cases)) => cases,
        None => panic!(
            "unknown self-check `{}`",
            core::str::from_utf8(name).unwrap_or("?")
        ),
    }
}

// --- Self-checks ------------------------------------------------------------

fn deliberate_panic() {
    panic!("deliberate panic to check failure reporting");
}

fn hang_forever() {
    loop {
        core::hint::spin_loop();
    }
}

/// Maps a page as a cell's (user, readable, executable, holding a `ret`)
/// at `0x40_0000` in a fresh lower half, loads that half, and returns the
/// page's address: what a stray kernel pointer into a cell would reach.
fn load_a_user_page() -> u64 {
    use crate::arch::platform::Format;
    use rhizo_mm::paging::{PageSize, PageTable};
    const PAGE: u64 = 0x40_0000;
    #[cfg(target_arch = "x86_64")]
    const RET: u64 = 0xc3;
    #[cfg(target_arch = "aarch64")]
    const RET: u64 = 0xd65f_03c0;
    let mut alloc = || memory::with_frames(|f| f.alloc()).flatten();
    let pt = PageTable::<Format>::new(&mut DirectMap, &mut alloc).expect("a root");
    if arch::user::CELL_ROOT_HAS_KERNEL_HALF {
        pt.share_upper_half(&mut DirectMap, &memory::kernel_tables());
    }
    let frame = alloc().expect("a frame");
    DirectMap.zero_frame(frame);
    DirectMap.write_u64(frame, RET);
    pt.map(
        &mut DirectMap,
        &mut alloc,
        PAGE,
        frame,
        PageSize::Small,
        PageFlags::USER,
    )
    .expect("map the page");
    arch::user::load_tables(pt.root());
    PAGE
}

fn kernel_reads_a_user_page() {
    let page = load_a_user_page() as *const u64;
    // SAFETY: deliberately outside the user-access helpers; the guard must
    // turn it into a fault that ends the run.
    let value = unsafe { page.read_volatile() };
    panic!("the kernel read a user page: {value:#x}");
}

fn kernel_executes_a_user_page() {
    let page = load_a_user_page();
    // SAFETY: deliberately invalid: the page holds a `ret`, which the guard
    // must refuse to fetch, ending the run.
    let f: extern "C" fn() = unsafe { core::mem::transmute(page as usize) };
    f();
    panic!("the kernel executed a user page");
}

fn write_to_null() {
    let null = core::hint::black_box(0usize) as *mut u64;
    // SAFETY: deliberately invalid; the resulting page fault ends the run.
    unsafe { null.write_volatile(1) };
}

fn overflow_the_stack() {
    #[allow(unconditional_recursion)]
    fn recurse(depth: u64) -> u64 {
        let frame = core::hint::black_box([depth as u8; 512]);
        recurse(depth + 1) + frame[0] as u64
    }
    core::hint::black_box(recurse(0));
}

fn execute_invalid_opcode() {
    arch::cpu::execute_invalid_instruction();
}

fn allocate_too_much() {
    let v: Vec<u8> = Vec::with_capacity(1 << 40);
    core::hint::black_box(v);
}

mod expected {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../cells/expected.rs"));
}

/// Throwaway: one cell maps its own 8 MiB file 0, 1 and 2 times.
pub(super) fn probe_twice() {
    use crate::cell::now_ns;
    use core::fmt::Write;
    let mut console = rhizo_hal::ConsoleWriter(&mut arch::console::BootConsole);
    for (how, keep) in [("found ", None), ("copies", Some(0)), ("found ", None), ("copies", Some(0))] {
        crate::cell::limit_kept_pages(keep);
        for times in [&b"0"[..], b"1", b"2", b"8"] {
            memory_balance();
            let mut host = Host::new();
            let free = memory::free_bytes();
            let t0 = now_ns();
            let id = spawn(&mut host, "hog", &[b"cache", b"twice", times]);
            while !host.output(id).is_some_and(|o| o.ends_with(b"exhausted\n")) {
                assert!(host.finished(id).is_none(), "{:?}", host.finished(id));
                host.step();
            }
            let _ = writeln!(console, "\nSTART twice {how} x{}: {} us, memory {} KiB, kept {}", times.escape_ascii(),
                (now_ns() - t0) / 1000, (free - memory::free_bytes()) >> 10, crate::cell::kept_pages());
        }
    }
    crate::cell::limit_kept_pages(None);
    memory_balance();
}

/// Throwaway: three starts of a program with files of its own, in one
/// domain, with the pages found (kept) and with own copies.
pub(super) fn probe_starts(set: &str, argv: &[&str], times: usize) {
    use crate::cell::now_ns;
    use core::fmt::Write;
    let mut console = rhizo_hal::ConsoleWriter(&mut arch::console::BootConsole);
    let Some(files) = crate::cell::private_set(set) else { return };
    let argv: Vec<&[u8]> = argv.iter().map(|a| a.as_bytes()).collect();
    crate::cell::FORCE.store(0x7fff_0000, core::sync::atomic::Ordering::Relaxed);
    for (how, keep) in [("found ", None), ("copies", Some(0)), ("found ", None), ("copies", Some(0))] {
        crate::cell::limit_kept_pages(keep);
        memory_balance(); // drops what is kept
        let mut host = Host::new();
        for start in 0..times {
            let free = memory::free_bytes();
            let mut least = free;
            let t0 = now_ns();
            let id = host.spawn_file(files.clone(), if argv[0] == b"hello" { b"usr/bin/hello" } else { argv[0] }, &argv, &[], true, false).expect("starts");
            let loaded = now_ns() - t0;
            let mut next = 0;
            host.run(|h| {
                least = least.min(memory::free_bytes());
                if now_ns() > next {
                    next = now_ns() + 1_000_000_000;
                    rhizo_hal::Console::write_bytes(&mut arch::console::BootConsole, b".");
                }
                h.finished(id).is_some()
            });
            let all = now_ns() - t0;
            if start < 3 || start + 1 == times {
                let _ = writeln!(console, "\nSTART {set} {how} #{}: load {} ns, to its end {} ns, memory {} KiB, kept {}, {:?}",
                    start + 1, loaded, all, (free - least) >> 10,
                    crate::cell::kept_pages_of(0x7fff_0000), host.finished(id).map(|f| f.ending));
            }
        }
        drop(host);
    }
    crate::cell::limit_kept_pages(None);
    crate::cell::FORCE.store(0, core::sync::atomic::Ordering::Relaxed);
    memory_balance();
}
