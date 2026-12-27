//! Several CPUs (spec `multi-core`).

use super::*;
use crate::cell::{cell_frames, now_ns};
use core::sync::atomic::{AtomicU64, Ordering};
use rhizo_cap::{HOST, Spec};
use rhizo_cell::quota::{Meter, Quota};
use rhizo_mm::LARGE_PAGE_SIZE;
use rhizo_mm::cow::Frames;
use rhizo_mm::paging::PageSize;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(every_cpu_has_its_number_and_own_stack),
    ktest_case!(kernel_globals_are_safe_across_cpus),
    ktest_case!(memory_set_aside_is_given_once),
    ktest_case!(memory_set_aside_within_a_copy),
    ktest_case!(timed_waits_last_as_long_on_every_cpu),
    ktest_case!(idle_cpus_wake_only_for_deadlines),
    ktest_case!(cells_due_together_run_together, 2),
    ktest_case!(a_placed_cell_wakes_an_idle_cpu),
    ktest_case!(a_sleeping_cell_wakes_while_the_host_works),
    ktest_case!(a_cell_read_at_each_pass_stays_on_its_cpu),
    ktest_case!(a_run_with_a_time_limit_ends_on_time),
    ktest_case!(a_run_sees_a_cell_stop_on_another_cpu),
    ktest_case!(a_run_sees_a_condition_that_wakes_nobody),
    ktest_case!(cells_run_on_every_cpu),
    ktest_case!(busy_cpus_do_not_starve_a_cell),
    ktest_case!(cells_in_parallel_stay_isolated),
    ktest_case!(unmapped_page_is_gone_on_every_cpu, 74),
    ktest_case!(part_of_a_large_page_changes_on_every_cpu),
    ktest_case!(a_cell_on_several_cpus_survives_suspend_and_fork, 95),
    ktest_case!(host_operations_leave_other_cells_running, 143),
    ktest_case!(long_calls_and_the_host_that_waits),
    ktest_case!(a_cell_beside_long_calls_gets_its_turns),
    ktest_case!(a_cell_beside_long_prints_gets_its_turns),
    ktest_case!(a_cut_unmapping_is_whole_for_other_threads),
    ktest_case!(cut_mappings_are_whole_for_other_threads),
    ktest_case!(a_cut_call_goes_on_without_its_code),
    ktest_case!(a_cut_call_leaves_no_old_memory),
    ktest_case!(cut_reads_and_writes_are_whole_for_other_threads),
    ktest_case!(mixed_host_operations_during_a_run_are_invisible),
    ktest_case!(threads_of_a_cell_run_on_several_cpus_at_once),
    ktest_case!(reserved_cells_take_large_pages_at_once),
    ktest_case!(a_limit_given_to_a_copy_is_set_aside_once),
    ktest_case!(copies_do_not_silence_another_cell),
    ktest_case!(a_limit_is_set_aside_as_it_is_admitted),
    ktest_case!(channels_of_children_that_end_stay_set_aside),
];

/// The current stack pointer, roughly: the address of a local.
fn stack_address(_: u64) -> u64 {
    let local = 0u8;
    core::hint::black_box(&local) as *const u8 as u64
}

fn cpu_number(_: u64) -> u64 {
    arch::cpu::index() as u64
}

fn every_cpu_has_its_number_and_own_stack() {
    let mut stacks = Vec::new();
    stacks.push(stack_address(0));
    assert_eq!(arch::cpu::index(), 0, "tests run on the boot CPU");
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, cpu_number, 0);
        assert_eq!(crate::smp::join(cpu), cpu as u64);
        crate::smp::post(cpu, stack_address, 0);
        stacks.push(crate::smp::join(cpu));
    }
    for (cpu, &sp) in stacks.iter().enumerate() {
        let guard = crate::smp::stack_guard(cpu);
        assert!(
            sp > guard && sp - guard <= 0x1_1000,
            "CPU {cpu}: stack {sp:#x} is not above its guard {guard:#x}"
        );
        assert!(
            memory::translate(guard).is_none(),
            "CPU {cpu}: guard mapped"
        );
    }
}

/// Shared by the CPUs in `kernel_globals_are_safe_across_cpus`.
static COUNTER: crate::sync::Global<(u64, u64)> = crate::sync::Global::new((0, 0));

/// Increments both halves of [`COUNTER`] `rounds` times, allocating and
/// freeing kernel heap in between; returns the CPU's number.
fn hammer(rounds: u64) -> u64 {
    for i in 0..rounds {
        COUNTER.with(|(a, b)| {
            *a += 1;
            core::hint::black_box(&*a);
            *b += 1;
        });
        let boxed = Box::new([i; 16]);
        assert_eq!(core::hint::black_box(&boxed)[15], i);
    }
    arch::cpu::index() as u64
}

fn kernel_globals_are_safe_across_cpus() {
    const ROUNDS: u64 = 20_000;
    let cpus = crate::smp::count();
    let before = COUNTER.with(|c| *c);
    let heap_before = crate::heap::stats();
    for cpu in 1..cpus {
        crate::smp::post(cpu, hammer, ROUNDS);
    }
    assert_eq!(hammer(ROUNDS), 0);
    for cpu in 1..cpus {
        assert_eq!(crate::smp::join(cpu), cpu as u64);
    }
    let added = ROUNDS * cpus as u64;
    assert_eq!(COUNTER.with(|c| *c), (before.0 + added, before.1 + added));
    assert_eq!(
        crate::heap::stats().live,
        heap_before.live,
        "every allocation freed"
    );
}

/// Asks for `bytes` for a copy; 1 if they were set aside.
fn ask(bytes: u64) -> u64 {
    memory::set_aside(bytes, 0, 0).into()
}

/// Lets go of what this CPU set aside, if anything.
fn let_go(_: u64) -> u64 {
    memory::release_aside();
    0
}

/// CPUs that ask at once for more than half of what cells may take are not
/// told yes for the same memory: one gets it, and the others once it is
/// released (spec `isolation`, "Copies of shared files ask for memory").
fn memory_set_aside_is_given_once() {
    let cpus = crate::smp::count();
    let before = memory::RESERVE.frames();
    let bytes = memory::free_for_cells() * FRAME_SIZE / 8 * 5;
    for round in 0..50 {
        for cpu in 1..cpus {
            crate::smp::post(cpu, ask, bytes);
        }
        let given = ask(bytes) + (1..cpus).map(crate::smp::join).sum::<u64>();
        assert_eq!(given, 1, "round {round}, {cpus} CPUs");
        assert_eq!(ask(bytes), 0, "round {round}: still set aside");
        for cpu in 1..cpus {
            crate::smp::post(cpu, let_go, 0);
        }
        let_go(0);
        (1..cpus).for_each(|cpu| {
            crate::smp::join(cpu);
        });
        assert_eq!(memory::RESERVE.frames(), before);
    }
}

/// Holds memory as a copy does and, within it, as a queue does: refused what
/// the copy holds, given the rest, then given a little, of which the heap
/// takes a frame. 0 if what is set aside is right after each step.
fn hold_within(_: u64) -> u64 {
    const COPY: u64 = 8;
    const QUEUE: u64 = 4;
    let before = memory::RESERVE.frames();
    let is = |more: u64| memory::RESERVE.frames() == before + more;
    let ask = |frames: u64| memory::set_aside(frames * FRAME_SIZE, 0, 0);
    let free = memory::free_for_cells();
    let mut right = ask(COPY) && is(COPY);
    // What the copy holds is not there for the queue to take.
    right &= !memory::set_aside_within(|| ask(free - COPY + 1)) && is(COPY);
    right &= memory::set_aside_within(|| ask(free - COPY)) && is(free);
    memory::release_within();
    right &= memory::set_aside_within(|| ask(QUEUE));
    right &= is(COPY + QUEUE);
    memory::heap_took(1);
    right &= is(COPY + QUEUE - 1);
    memory::release_within();
    right &= is(COPY);
    memory::heap_took(1);
    right &= is(COPY - 1);
    memory::release_aside();
    (!(right && is(0))).into()
}

/// A queue that grows while its CPU makes a copy takes nothing from what the
/// copy holds, and leaves it held: neither is set aside for ever (spec
/// `cell-hierarchy`, "Queues ask before they grow"). On each CPU in turn.
fn memory_set_aside_within_a_copy() {
    assert_eq!(hold_within(0), 0);
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, hold_within, 0);
        assert_eq!(crate::smp::join(cpu), 0, "CPU {cpu}");
    }
}

/// A 20 ms wait on each CPU's own timer lasts 20 ms by the counter, on
/// the secondary CPUs as on the boot CPU (spec `multi-core`: x86_64
/// secondary CPUs once kept the local APIC timer's reset divider, and
/// such a wait ended after 1.3 ms on QEMU). The longest of three tries, as
/// another interrupt may end a wait early.
fn timed_waits_last_as_long_on_every_cpu() {
    const WAIT_NS: u64 = 20_000_000;
    for cpu in 0..crate::smp::count() {
        let took = (0..3)
            .map(|_| {
                if cpu == 0 {
                    crate::cell::timed_wait(WAIT_NS)
                } else {
                    crate::smp::post(cpu, crate::cell::timed_wait, WAIT_NS);
                    crate::smp::join(cpu)
                }
            })
            .max()
            .unwrap_or(0);
        assert!(
            (WAIT_NS * 9 / 10..WAIT_NS * 10).contains(&took),
            "CPU {cpu}: a {WAIT_NS} ns wait took {took} ns"
        );
    }
}

/// Every CPU idles while one cell sleeps 300 ms: the CPUs leave their
/// waits a handful of times in all, not at every slice (spec `multi-core`,
/// idle CPUs use no time: each idle CPU once looked again every 10 ms while
/// a cell slept), and the sleeper still ends on time.
fn idle_cpus_wake_only_for_deadlines() {
    use crate::prof::{self, Count};
    let now = || arch::timer::cycles_to_ns(arch::timer::Counter.cycles()).unwrap_or(0);
    let mut host = Host::new();
    host.wait_unwatched();
    let id = spawn(&mut host, "sleeper", &[b"300"]);
    let (w0, t0) = (prof::get(Count::IdleWakeups), now());
    host.run(|h| h.finished(id).is_some());
    let (wakeups, took) = (prof::get(Count::IdleWakeups) - w0, now() - t0);
    assert_eq!(ended(&host, id), (Ending::Exit(0), "slept ok\n".into()));
    let cpus = crate::smp::count() as u64;
    assert!(
        wakeups <= 4 * cpus,
        "{cpus} CPUs left their waits {wakeups} times in 300 ms"
    );
    assert!(took < 400_000_000, "the 300 ms sleeper took {took} ns");
}

/// Spec `multi-core`, "Cells due together": three cells wake at the same
/// moments while every CPU idles, and each then keeps its CPU for 8 ms, less
/// than a slice. The CPU whose timer covers the deadline takes one and wakes
/// a CPU for each of the others: they all start before any can
/// have stopped, where the others waited for the first to stop. In one of
/// the 20 moments at least, as a busy host may hold a CPU back in any.
fn cells_due_together_run_together() {
    if crate::smp::count() < 3 {
        return; // each needs a CPU
    }
    let mut host = Host::new();
    host.wait_unwatched();
    let cells = [(); 3].map(|()| spawn(&mut host, "sleeper", &[b"8", b"together"]));
    host.run(|h| cells.iter().all(|&c| h.finished(c).is_some()));
    let late = cells.map(|c| {
        let cell = host.finished(c).expect("it ended");
        assert_eq!((cell.ending, cell.output.len()), (Ending::Exit(0), 20 * 8));
        let ns = |b: &[u8]| u64::from_le_bytes(b.try_into().expect("8 bytes"));
        cell.output.chunks(8).map(ns).collect::<Vec<u64>>()
    });
    let soon = |at: usize| late.iter().all(|late| late[at] < 8_000_000);
    assert!((0..20).any(soon), "one always waited, ns late: {late:?}");
}

/// A cell the host places in a running host while the other CPUs idle runs
/// at once, though the boot CPU, busy with the host's own work (here the stop
/// condition), takes no cell: placing it wakes one of them.
fn a_placed_cell_wakes_an_idle_cpu() {
    if crate::smp::count() == 1 {
        return; // only the boot CPU could run it
    }
    let now = || arch::timer::cycles_to_ns(arch::timer::Counter.cycles()).unwrap_or(0);
    let mut host = Host::new();
    let asleep = spawn(&mut host, "sleeper", &[b"3600000"]); // the run goes on
    let mut ran = false;
    host.run(|h| {
        if !h.others_idle() {
            return false;
        }
        // They take over the sleeper's deadline first.
        assert!(h.charged_frames(asleep).is_some());
        // Past a tick that was on its way to one of them as it went idle.
        let t0 = now();
        while now() - t0 < 20_000_000 {}
        let id = spawn(h, "spin", &[]);
        // An idle CPU looks by itself no sooner than a second after it went
        // idle (to report free memory).
        let placed = now();
        while !ran && now() - placed < 500_000_000 {
            ran = !h.others_idle();
        }
        assert!(h.kill(id));
        true
    });
    assert!(ran, "no CPU took the cell in 500 ms");
    assert!(host.kill(asleep));
}

/// Spec `multi-core`, "A cell sleeping while the host works": the boot CPU
/// works for the host in the stop condition, long after its first operation
/// on a cell, and another CPU runs a cell whose sleep ends meanwhile, also
/// when the boot CPU's own timer was to wake it, or when the cell went to
/// sleep in the boot CPU's last slice, and no timer was.
fn a_sleeping_cell_wakes_while_the_host_works() {
    if crate::smp::count() == 1 {
        return; // only the boot CPU could run it
    }
    let now = || arch::timer::cycles_to_ns(arch::timer::Counter.cycles()).unwrap_or(0);
    // An idle CPU looks by itself within 2 s: some rounds start well before.
    for round in 0..8 {
        let own_timer = round % 2 == 0;
        let mut host = Host::new();
        let mut id = spawn(&mut host, "sleeper", &[b"200"]);
        let mut seen = false;
        host.run_until(now() + 10_000_000_000, |h| {
            if h.finished(id).is_some() {
                // Its sleep ended before the others were idle.
                id = spawn(h, "sleeper", &[b"200"]);
                return false;
            }
            if !h.leave_sleeper_to_boot(own_timer) {
                return false;
            }
            seen = true;
            assert!(h.charged_frames(id).is_some());
            let t0 = now();
            while !h.end_waits() && now() - t0 < 1_000_000_000 {}
            assert!(h.end_waits(), "own timer {own_timer}: asleep for 1 s");
            true
        });
        assert!(seen, "own timer {own_timer}: never left to the boot CPU");
    }
}

/// A stop condition that reads a computing cell at each pass leaves it to
/// the CPU that runs it (change `hand-over-while-host-works`): given to an
/// idle CPU each time, it would be interrupted there by the next pass and
/// hardly run. It may start on another CPU and be interrupted until the boot
/// CPU has it: then a pass wakes nobody.
fn a_cell_read_at_each_pass_stays_on_its_cpu() {
    use crate::prof::{self, Count};
    if crate::smp::count() == 1 {
        return; // no other CPU to wake
    }
    let mut host = Host::new();
    host.wait_unwatched();
    host.look_every(Some(1_000_000));
    let id = spawn(&mut host, "progress", &[]);
    let mut woken = Vec::new();
    while woken.len() < 10 && woken.last().is_none_or(|&n| n >= 25) {
        let (before, mut passes) = (prof::get(Count::IdleWakeups), 0);
        host.run(|h| {
            assert!(h.output(id).is_some(), "it runs for ever");
            passes += 1;
            passes == 50
        });
        woken.push(prof::get(Count::IdleWakeups) - before);
    }
    assert!(
        woken.last().is_some_and(|&n| n < 25),
        "CPUs woken {woken:?} times in 50 passes each"
    );
}

/// Cells that sleep an hour while every CPU idles: a run limited to 50 ms
/// ends soon after its limit (500 ms leaves room for an emulated machine on
/// a busy host, far below the hardware's longest wait, 2 s or more), again
/// and again, whichever CPU's timer holds the hour (spec `scheduling`, change `fix-lost-wakeup-smp`). Before,
/// on several CPUs the boot CPU waited for a wake-up only, when another
/// CPU's timer held the hour, and the run outlived its limit by that hour.
fn a_run_with_a_time_limit_ends_on_time() {
    let now = || arch::timer::cycles_to_ns(arch::timer::Counter.cycles()).unwrap_or(0);
    let mut host = Host::new();
    host.wait_unwatched();
    let ids: Vec<u32> = (0..crate::smp::count())
        .map(|_| spawn(&mut host, "sleeper", &[b"3600000"]))
        .collect();
    for round in 0..20 {
        let t0 = now();
        host.run_until(t0 + 50_000_000, |_| false);
        let took = now() - t0;
        assert!(
            took < 500_000_000,
            "round {round}: a run limited to 50 ms took {took} ns"
        );
    }
    for id in ids {
        assert!(host.asleep(id), "cell {id} still sleeps its hour");
        assert!(host.kill(id));
    }
}

/// A run until a cell has printed ends soon after the cell printed and
/// stopped, round after round, whichever CPU ran it (spec `multi-core`;
/// found by task 2.6 of `add-cell-hierarchy`). Before, when the cell
/// stopped on another CPU after the boot CPU had checked the run's stop
/// condition but before it idled, no wake-up told the boot CPU, which
/// then waited for the cell's next deadline (an hour) or the network
/// card's next poll: the run went on long after its condition held.
fn a_run_sees_a_cell_stop_on_another_cpu() {
    let now = || arch::timer::cycles_to_ns(arch::timer::Counter.cycles()).unwrap_or(0);
    let mut host = Host::new();
    host.wait_unwatched();
    for round in 0..50 {
        let id = spawn(&mut host, "idle", &[]);
        let t0 = now();
        host.run_until(t0 + 2_000_000_000, |h| {
            h.output(id).is_some_and(|o| o == b"idle\n")
        });
        let took = now() - t0;
        assert_eq!(host.output(id), Some(&b"idle\n"[..]), "round {round}");
        assert!(
            took < 1_000_000_000,
            "round {round}: the run ended {took} ns after it started"
        );
        assert!(host.kill(id));
    }
}

/// A run ends soon after its condition holds though no cell stops: the
/// other CPUs each spin a cell, the boot CPU has none, and nothing wakes it
/// (what tests rely on: `Host::wait_unwatched` says when they do not).
fn a_run_sees_a_condition_that_wakes_nobody() {
    let now = || arch::timer::cycles_to_ns(arch::timer::Counter.cycles()).unwrap_or(0);
    let mut host = Host::new();
    let spinners: Vec<u32> = (1..crate::smp::count())
        .map(|_| spawn(&mut host, "spin", &[]))
        .collect();
    for round in 0..5 {
        let t0 = now();
        host.run_until(t0 + 5_000_000_000, |_| now() > t0 + 50_000_000);
        let took = now() - t0;
        assert!(took < 2_000_000_000, "round {round}: seen after {took} ns");
    }
    for id in spinners {
        assert!(host.kill(id));
    }
}

/// Every CPU online, as a mask.
fn all_cpus() -> u32 {
    u32::MAX >> (32 - crate::smp::count())
}

/// Two CPU-bound cells per CPU, started together: they all finish, and
/// between them they ran on every CPU (spec `multi-core`, cells in
/// parallel).
fn cells_run_on_every_cpu() {
    let mut host = Host::new();
    let ids: Vec<u32> = (0..2 * crate::smp::count())
        .map(|_| spawn(&mut host, "spin", &[b"20"]))
        .collect();
    host.run(|_| false);
    let mut cpus = 0;
    for id in ids {
        assert_eq!(ended(&host, id).0, Ending::Exit(0));
        cpus |= host.finished(id).expect("ended").cpus;
    }
    assert_eq!(cpus, all_cpus(), "the cells used every CPU");
}

/// More cells spinning for ever than there are CPUs: a cell that prints
/// and exits still gets its turn (spec `scheduling`, preemption, on every
/// CPU).
fn busy_cpus_do_not_starve_a_cell() {
    let mut host = Host::new();
    let spinners: Vec<u32> = (0..crate::smp::count() + 1)
        .map(|_| spawn(&mut host, "spin", &[]))
        .collect();
    let hello = spawn(&mut host, "hello", &[]);
    host.run(|h| h.finished(hello).is_some());
    assert_eq!(
        ended(&host, hello),
        (Ending::Exit(0), "hello from a cell\n".into())
    );
    assert_eq!(host.live(), spinners.len(), "the spinners still run");
    for id in spinners {
        assert!(host.kill(id));
    }
}

/// Four copies each of programs that use memory, files, threads and time,
/// all at once on every CPU: each prints exactly what it prints alone, and
/// all memory comes back.
fn cells_in_parallel_stay_isolated() {
    let programs = ["counter", "filer", "libc_threads", "chatter", "threads"];
    let round = || {
        let mut host = Host::new();
        let mut ids = Vec::new();
        for _ in 0..4 {
            for name in programs {
                ids.push((name, spawn(&mut host, name, &[])));
            }
        }
        host.run(|_| false);
        for (name, id) in ids {
            assert_eq!(
                ended(&host, id),
                (Ending::Exit(0), expected_output(name).into()),
                "{name}"
            );
        }
        drop(host);
        crate::cell::drop_images(); // free memory with no image kept loaded
    };
    // The first round grows the kernel heap, which keeps the frames it grows
    // into (as `assert_no_leak` does), so the check does not depend on which
    // tests ran before this one.
    round();
    let before = free_or_in_heap();
    round();
    assert_eq!(free_or_in_heap(), before);
}

/// `parsum` with `threads` threads summing `millions` million rounds,
/// alone on every CPU: its output, and the most CPUs that ran its threads
/// at the same time.
fn parsum(threads: &[u8], millions: &[u8]) -> (alloc::string::String, u32) {
    let mut host = Host::new();
    let id = spawn(&mut host, "parsum", &[threads, millions]);
    host.run(|h| h.finished(id).is_some());
    let (ending, output) = ended(&host, id);
    assert_eq!(ending, Ending::Exit(0), "{output}");
    (output, host.finished(id).expect("ended").peak)
}

/// Four threads of one cell on four CPUs: the same sum as one thread (and
/// as Linux, `cells/expected.rs`), with threads of the cell running on
/// several CPUs at the same time (spec `threads`, threads of a cell in
/// parallel; `scheduling`, idle CPUs run threads of running cells). The
/// speed-up itself is measured by `cell.thread_scaling_pct`, not here: it
/// depends on the host's spare cores.
fn threads_of_a_cell_run_on_several_cpus_at_once() {
    in_both_table_modes(threads_run_at_once);
}

fn threads_run_at_once() {
    run_expected("parsum");
    let (one, _) = parsum(b"1", b"24");
    let (four, peak) = parsum(b"4", b"24");
    assert_eq!(four, one, "the sum does not depend on the threads");
    assert_eq!(one, "sum 2868a16807fecd08\n");
    if crate::smp::count() >= 2 {
        assert!(peak >= 2, "its threads ran on {peak} CPU at a time");
    } else {
        assert_eq!(peak, 1, "one CPU: one thread at a time");
    }
}

/// A thread keeps reading a page that another unmaps on another CPU: once
/// the unmap has returned, the reader's next read faults; it never reads
/// the page after it saw the flag raised after the unmap (spec
/// `multi-core`, TLB coherence; on x86_64 a shootdown). Several rounds, the
/// race being the point; after the first (which caches the executable),
/// every frame comes back.
fn unmapped_page_is_gone_on_every_cpu() {
    run_expected("shootdown");
    let before = free_or_in_heap();
    in_both_table_modes(|| {
        for _ in 0..4 {
            run_expected("shootdown");
        }
    });
    assert_eq!(free_or_in_heap(), before, "every frame returned");
}

/// Threads write 2 MiB pages on other CPUs while part of each is made read
/// only and part unmapped: no write is lost or late, and every frame comes
/// back (spec `linux-abi`, change `add-bun-workload`).
fn part_of_a_large_page_changes_on_every_cpu() {
    run_expected("changed_parts");
    let before = free_or_in_heap();
    in_both_table_modes(|| {
        for _ in 0..2 {
            run_expected("changed_parts");
            let (ending, out) = crate::cell::run(
                crate::cell::test_image("changed_parts"),
                &[b"changed_parts", b"ro"],
            )
            .unwrap();
            assert_eq!(
                ending,
                Ending::Fault,
                "{}",
                alloc::string::String::from_utf8_lossy(&out)
            );
        }
    });
    assert_eq!(free_or_in_heap(), before, "every frame returned");
}

/// `parsum` computing with 4 threads on every CPU, stopped after each slice
/// of the boot CPU (one for each cell if it did not run in the last), then
/// suspended and resumed from its snapshot's bytes, or once forked into two
/// children, until it ends: the resumed cell and both children print the
/// uninterrupted sum (spec `multi-core`, cells stopped before host
/// operations). Every cell ends; the frames of cells that ran on several
/// CPUs are checked by `unmapped_page_is_gone_on_every_cpu` and
/// `cells_in_parallel_stay_isolated`.
fn a_cell_on_several_cpus_survives_suspend_and_fork() {
    const SUM: &str = "sum c75f7d3df19f452d\n";
    let mut host = Host::new();
    let mut id = spawn(&mut host, "parsum", &[b"4", b"96"]);
    let mut children = Vec::new();
    let mut output = Vec::new();
    let mut round = 0;
    let mut rounds = snapshots::Rounds::default();
    let mut slices = 1;
    // Rounds through a file with a child alive.
    let mut beside = 0;
    loop {
        // Asked before the run starts, then after each slice.
        let mut asked = 0;
        host.run(|_| {
            asked += 1;
            asked > slices
        });
        if host.finished(id).is_some() {
            break;
        }
        round += 1;
        if round == 1 {
            children = host.fork(id, 2).expect("fork");
            continue;
        }
        let snapshot = host.suspend(id).expect("live");
        output.extend_from_slice(&host.finished(id).expect("suspended").output);
        let files = rounds.files;
        id = host
            .resume(rounds.reload(snapshot), Resume::Lazy, true, false)
            .expect("resume");
        // Each resume puts the cell behind its children: after a round in
        // which it did not run, a slice for each of them and for it. On one
        // CPU it would otherwise run only once they had ended.
        if rounds.files > files {
            slices = 1;
            beside += children.iter().any(|&c| host.finished(c).is_none()) as u32;
        } else {
            slices = 1 + children.len();
        }
    }
    // The first stop is the fork's.
    assert!(rounds.files >= 1, "stopped only {round} times");
    // The first of them is before the cell runs beside its children; a fast
    // machine may need no more than a few in all.
    assert!(
        beside >= 2 || rounds.files < 10,
        "ran beside a child in {beside} of {} rounds",
        rounds.files
    );
    host.run(|_| false);
    let (ending, last) = ended(&host, id);
    assert_eq!(ending, Ending::Exit(0));
    output.extend_from_slice(last.as_bytes());
    assert_eq!(alloc::string::String::from_utf8_lossy(&output), SUM);
    for id in children {
        assert_eq!(
            ended(&host, id),
            (Ending::Exit(0), SUM.into()),
            "child {id}"
        );
    }
    assert_eq!(host.live(), 0);
}

/// Starts `progress` and watches its two words ([`Host::watch`]): rounds
/// made and longest gap.
fn watched_progress(host: &mut Host) -> (u32, crate::cell::Watched) {
    // The boot CPU looks often even while the other CPUs run every cell.
    host.look_every(Some(1_000_000));
    let id = spawn(host, "progress", &[]);
    host.run(|h| h.output(id).is_some_and(|o| o.ends_with(b"\n")));
    let line = alloc::string::String::from_utf8_lossy(host.output(id).expect("live")).into_owned();
    let hex = line.trim().strip_prefix("at 0x").expect("its address");
    let addr = u64::from_str_radix(hex, 16).expect("hexadecimal");
    (id, host.watch(id, addr, 2).expect("its own page"))
}

/// `progress` next to a spinning cell on every CPU, while the host forks
/// the spinner, kills the child, suspends the spinner and resumes it, over
/// and over from the run's stop condition, never ending the run:
/// `progress` keeps counting through every batch of these operations (spec
/// `multi-core`, a host operation stops only the CPUs running its cell).
/// With one or two CPUs nothing else can run while the boot CPU works for
/// the host; the operations still work.
fn host_operations_leave_other_cells_running() {
    use core::sync::atomic::Ordering;
    let mut host = Host::new();
    let (watcher, watched) = watched_progress(&mut host);
    let mut spinner = spawn(&mut host, "spin", &[]);
    let mut progress = Vec::new();
    let mut started = false;
    host.run(|h| {
        // Asked once before the other CPUs start.
        if !core::mem::replace(&mut started, true) {
            return false;
        }
        let before = watched.word(0).load(Ordering::Relaxed);
        let t0 = crate::cell::now_ns();
        let mut rounds = 0;
        while rounds < 4 || crate::cell::now_ns() - t0 < 50_000_000 {
            let children = h.fork(spinner, 1).expect("fork the spinner");
            assert!(h.kill(children[0]));
            let snapshot = h.suspend(spinner).expect("suspend the spinner");
            spinner = h
                .resume(snapshot, Resume::Lazy, false, false)
                .expect("resume the spinner");
            rounds += 1;
        }
        progress.push(watched.word(0).load(Ordering::Relaxed) - before);
        progress.len() == 5
    });
    if crate::smp::count() >= 3 {
        assert!(
            progress.iter().all(|&rounds| rounds > 0),
            "progress stood still during host operations: {progress:?}"
        );
    }
    assert!(host.kill(spinner));
    assert!(host.kill(watcher));
    assert_eq!(host.live(), 0);
}

/// A cell makes one long system call of each kind while the host asks for
/// the cell every 5 ms, 32 times at most: prints how long the call took, the
/// first time and the shortest, the host's longest request, and the longest
/// time between two looks (spec `scheduling`, "Long system calls give up the
/// CPU"). With several CPUs the cell runs on CPU 1 only, and a request waits
/// for it there; with one, the host waits for its own CPU.
fn long_calls_and_the_host_that_waits() {
    let kinds = [
        "getrandom",
        "mmap",
        "mprotect-reserved",
        "mprotect-large",
        "mprotect-small",
        "munmap-large",
        "munmap-small",
        "write-new",
        "write-over",
        "read",
        "mmap-file",
        "mmap-file-again",
        "ftruncate",
        "close",
        "writev",
    ];
    let others = crate::smp::count() > 1;
    for kind in kinds {
        let mut host = Host::new();
        host.look_every(Some(1_000_000));
        let id = spawn(&mut host, "longcall", &[kind.as_bytes()]);
        let spec = Spec {
            cpus: u64::from(others) << 1,
            ..Spec::default()
        };
        host.place(id, HOST, spec, 0).expect("its CPU");
        let (mut last, mut answered, mut asks) = (None, 0, 0);
        let (mut request, mut between) = (0, 0);
        host.run(|h| {
            let mut now = now_ns();
            if asks < 32 && now - answered >= 5_000_000 {
                h.pending_pages(id);
                answered = now_ns();
                asks += 1;
                request = request.max(answered - now);
                now = answered;
            }
            between = between.max(now - last.replace(now).unwrap_or(now));
            h.finished(id).is_some()
        });
        let cpus = host.finished(id).expect("ended").cpus;
        assert_eq!(cpus, 1 << u32::from(others), "where it ran");
        let (ending, output) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{output}");
        // One that gives up the CPU: the host is answered in the middle of
        // the calls, not only between two. Counted, as an emulator that
        // waits for a CPU of its own stretches every time.
        if kind == "getrandom" {
            assert!(asks > 24, "answered {asks} times in three calls");
        }
        let line = alloc::format!(
            "long call: {} ns, {asks} requests, longest {request} ns, between two {between} ns\n",
            output.trim_end()
        );
        arch::console::BootConsole.write_bytes(line.as_bytes());
    }
}

/// A thread unmaps memory that another maps anew, again and again, while the
/// host asks for the cell all the time, and every eighth time saves it and
/// loads it back: either call takes effect as a whole, however often the
/// unmapping gave up the CPU half way (spec `scheduling`, "Memory mapped
/// behind a cut unmapping" and "A cell saved in the middle"). With one CPU
/// the unmapping goes on before the other thread and the host come to run.
fn a_cut_unmapping_is_whole_for_other_threads() {
    in_both_table_modes(|| cut_calls_are_whole(&[], true));
}

/// The same with `mmap`, `brk` and `mprotect`: a thread reads memory another
/// maps anew over itself and changes the permissions of, and never meets a
/// hole; new memory is whole and zero, also when the cell is saved half way.
fn cut_mappings_are_whole_for_other_threads() {
    in_both_table_modes(|| cut_calls_are_whole(&[b"over"], true));
}

/// Code that makes a call maps other code over itself, which has none: the
/// thread runs what comes after it, however often its call was cut. Not
/// saved: loaded back, a thread makes such a call again itself (design D2 of
/// `bound-long-calls`).
fn a_cut_call_goes_on_without_its_code() {
    cut_calls_are_whole(&[b"over", b"code"], false);
}

/// What a cut call replaced is gone for its thread too, whichever CPU went on
/// with it (spec `multi-core`, TLB coherence across CPUs): also without KPTI,
/// where a flush in the kernel reaches a cell's translations only while its
/// tables are loaded.
fn a_cut_call_leaves_no_old_memory() {
    in_both_table_modes(|| cut_calls_are_whole(&[b"stale"], false));
}

/// The same with a file: two threads read 4 MiB at a time from one
/// descriptor, each a part of the file without a gap, while they read at
/// offsets of their own and write the file anew (spec `scheduling`, "Two
/// threads read on one descriptor").
fn cut_reads_and_writes_are_whole_for_other_threads() {
    cut_calls_are_whole(&[b"files"], true);
}

/// `f` with KPTI off and on, where there is a choice: without it a flush in
/// the kernel reaches a cell's translations only on some CPUs' tables.
fn in_both_table_modes(f: impl Fn()) {
    if cfg!(target_arch = "x86_64") {
        arch::user::set_kpti(false);
        f();
        arch::user::set_kpti(true);
    }
    f();
}

/// Runs `torn` with `args` while the host asks for it, until its calls were
/// often enough found cut, and with `saves` saves it every eighth time.
fn cut_calls_are_whole(args: &[&[u8]], saves: bool) {
    let alone = crate::smp::count() == 1;
    let until = now_ns() + 10_000_000_000;
    let mut host = Host::new();
    host.look_every(Some(200_000));
    let mut id = spawn(&mut host, "torn", args);
    let (mut asks, mut cut) = (0u32, 0);
    host.run(|h| {
        asks += 1;
        cut += u32::from(h.in_a_cut_call(id));
        if saves
            && asks.is_multiple_of(8)
            && let Some(snapshot) = h.suspend(id)
        {
            let resumed = h.resume(snapshot, Resume::Lazy, true, true);
            id = resumed.expect("resumed");
        }
        // An emulator gets few rounds done: one cut is enough then.
        let late = cut > 0 && now_ns() > until;
        let enough = if alone { asks == 50 } else { cut == 20 || late };
        enough || h.finished(id).is_some()
    });
    assert!(host.kill(id), "it ended: {}", ended(&host, id).1);
}

/// Runs `longcall fill` with `n` calls of `len` bytes, and returns how long
/// the shortest call took and the turns `beside` got meanwhile: how often
/// its count moved again after it stood still.
fn fill(host: &mut Host, len: u64, n: u64, beside: Option<&crate::cell::Watched>) -> (u64, u64) {
    let args = [len, n].map(|n| alloc::format!("{n}"));
    let id = spawn(
        host,
        "longcall",
        &[b"fill", args[0].as_bytes(), args[1].as_bytes()],
    );
    let turns = turns_until_it_ends(host, id, beside);
    let (_, output) = ended(host, id);
    (output.trim().parse().expect("nanoseconds"), turns)
}

/// Runs `longcall print` with `n` calls that write `len` bytes to the
/// console, which nobody keeps, and returns how long one took and the turns
/// `beside` got meanwhile.
fn print(host: &mut Host, len: u64, n: u64, beside: Option<&crate::cell::Watched>) -> (u64, u64) {
    let args = [len, n].map(|n| alloc::format!("{n}"));
    let image = crate::cell::test_image("longcall");
    let argv: [&[u8]; 4] = [
        b"longcall",
        b"print",
        args[0].as_bytes(),
        args[1].as_bytes(),
    ];
    let start = now_ns();
    let id = host.spawn(image, &argv, false, false).expect("spawned");
    let turns = turns_until_it_ends(host, id, beside);
    ((now_ns() - start) / n, turns)
}

/// Runs `host` until cell `id` ends well, and returns the turns `beside` got
/// meanwhile.
fn turns_until_it_ends(host: &mut Host, id: u32, beside: Option<&crate::cell::Watched>) -> u64 {
    let (mut seen, mut moved, mut turns) = (0, false, 0);
    host.run(|h| {
        if let Some(watched) = beside {
            let rounds = watched.word(0).load(Ordering::Relaxed);
            let before = core::mem::replace(&mut moved, rounds != seen);
            turns += u64::from(moved && !before);
            seen = rounds;
        }
        h.finished(id).is_some()
    });
    let (ending, output) = ended(host, id);
    assert_eq!(ending, Ending::Exit(0), "{output}");
    turns
}

/// A cell that computes gets its turns beside one that makes calls of six
/// time slices, one after another, and no fewer beside one that makes the
/// same work in calls under a slice: those do not add up (spec
/// `scheduling`, "Other cells on one CPU"). The calls are sized by what one
/// takes on this machine, alone. With several CPUs each has its own.
fn a_cell_beside_long_calls_gets_its_turns() {
    turns_beside(fill, 32 << 20);
}

/// The same beside a cell that prints a long list of buffers with one call.
fn a_cell_beside_long_prints_gets_its_turns() {
    turns_beside(print, 1 << 30);
}

/// `most`: the bytes a call may take, what it holds of them at once in
/// memory.
fn turns_beside(
    calls: fn(&mut Host, u64, u64, Option<&crate::cell::Watched>) -> (u64, u64),
    most: u64,
) {
    const PROBE: u64 = 2 << 20;
    const CALLS: u64 = 8;
    if crate::smp::count() > 1 {
        return;
    }
    let mut host = Host::new();
    let (ns, _) = calls(&mut host, PROBE, 5, None);
    let len = (PROBE * 60_000_000 / ns).clamp(256 << 10, most) & !0xffff;
    let (other, watched) = watched_progress(&mut host);
    // In turns, so that a machine that slows down does so for both.
    let (mut long, mut short) = (0, 0);
    for _ in 0..CALLS / 2 {
        long += calls(&mut host, len, 2, Some(&watched)).1;
        short += calls(&mut host, len / 16, 2 * 16, Some(&watched)).1;
    }
    let turns = alloc::format!("{long} turns beside long calls, {short} beside short ones");
    arch::console::BootConsole
        .write_bytes(alloc::format!("{turns}: {len} bytes, {ns} ns for 2 MiB\n").as_bytes());
    // Uncut, one turn for each call.
    assert!(long > 2 * CALLS, "{turns}");
    assert!(3 * short >= 2 * long, "{turns}");
    assert!(host.kill(other));
}

/// Host operations mixed from the run's stop condition while cells run on
/// every CPU, each at its own pace: `counter` suspended and resumed from
/// its snapshot's bytes every fourth slice of the boot CPU, `parsum`
/// computing with 4 threads (on several CPUs at once) suspended and
/// resumed lazily then forked, then suspended and resumed eagerly from
/// its snapshot's bytes, and a spinner killed and replaced, until
/// `counter`, `parsum` and the fork end: every output is the uninterrupted
/// one, and no cell is lost (spec `multi-core`, cells stopped before host
/// operations). A resumed cell joins the back of the queue: with one CPU
/// and at most four cells queued, moving a cell there at most every fourth
/// slice lets it reach the front in between, so every cell gets to run.
fn mixed_host_operations_during_a_run_are_invisible() {
    const SUM: &str = "sum c75f7d3df19f452d\n";
    let mut host = Host::new();
    host.look_every(Some(1_000_000));
    let mut counter = spawn(&mut host, "counter", &[]);
    let mut parsum = spawn(&mut host, "parsum", &[b"4", b"96"]);
    let mut spinner = spawn(&mut host, "spin", &[]);
    let (mut counted, mut summed) = (Vec::new(), Vec::new());
    let mut child = None;
    let mut calls = 0u32;
    let through_bytes = |snapshot: Snapshot| {
        Snapshot::from_bytes(
            snapshot.export(&DirectMap, crate::arch::mem::crc32c),
            crate::arch::user::MACHINE,
            crate::arch::mem::crc32c,
        )
        .expect("valid")
    };
    host.run(|h| {
        calls += 1;
        // A cell may end on another CPU just before the host acts on it:
        // its record is there then.
        if calls % 4 == 1 && h.finished(counter).is_none() {
            match h.suspend(counter) {
                Some(snapshot) => {
                    counted.extend_from_slice(&h.finished(counter).expect("suspended").output);
                    counter = h
                        .resume(through_bytes(snapshot), Resume::Lazy, true, false)
                        .expect("resume counter");
                }
                None => assert!(h.finished(counter).is_some(), "counter not suspended"),
            }
        }
        // Forked once the other CPUs run, then every fourth time.
        if (calls == 2 || calls % 4 == 3) && h.finished(parsum).is_none() {
            match (child, h.suspend(parsum)) {
                (_, None) => assert!(h.finished(parsum).is_some(), "parsum not suspended"),
                (None, Some(snapshot)) => {
                    // Its fork comes from the resumed cell.
                    summed.extend_from_slice(&h.finished(parsum).expect("suspended").output);
                    parsum = h
                        .resume(snapshot, Resume::Lazy, true, false)
                        .expect("resume parsum");
                    child = h.fork(parsum, 1).map(|ids| ids[0]);
                }
                (Some(_), Some(snapshot)) => {
                    summed.extend_from_slice(&h.finished(parsum).expect("suspended").output);
                    parsum = h
                        .resume(through_bytes(snapshot), Resume::Eager, true, false)
                        .expect("resume parsum");
                }
            }
        }
        if calls.is_multiple_of(5) {
            assert!(h.kill(spinner));
            spinner = spawn(h, "spin", &[]);
        }
        let ended = |id: Option<u32>| id.is_some_and(|id| h.finished(id).is_some());
        ended(Some(counter)) && ended(Some(parsum)) && (child.is_none() || ended(child))
    });
    for (id, output, expected) in [
        (counter, &mut counted, expected_output("counter")),
        (parsum, &mut summed, SUM),
    ] {
        let (ending, last) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0));
        output.extend_from_slice(last.as_bytes());
        assert_eq!(alloc::string::String::from_utf8_lossy(output), expected);
    }
    let child = child.expect("parsum was forked");
    assert_eq!(ended(&host, child), (Ending::Exit(0), SUM.into()));
    assert!(calls > 3, "only {calls} rounds of operations");
    assert!(host.kill(spinner));
    assert_eq!(host.live(), 0);
}

/// How far `reserved_cells_take_large_pages_at_once` is: 0, the CPUs set
/// their limits aside; 1, they take and give back; 2, all counted.
static STEP: AtomicU64 = AtomicU64::new(0);
/// CPUs done with the step.
static DONE: AtomicU64 = AtomicU64::new(0);

fn wait_for_step(step: u64) {
    DONE.fetch_add(1, Ordering::SeqCst);
    while STEP.load(Ordering::SeqCst) < step {
        core::hint::spin_loop();
    }
}

/// Adds `frame` to a list in which each frame holds the address of the one
/// before.
fn chain(last: &mut u64, frame: u64) {
    DirectMap.write_u64(frame, *last);
    *last = frame;
}

fn unchain(last: &mut u64) -> Option<u64> {
    let frame = Some(*last).filter(|&f| f != 0)?;
    *last = DirectMap.read_u64(frame);
    Some(frame)
}

/// Takes the memory of a 2 MiB page and gives it back, in 4 KiB frames when
/// no whole block is free, as cells do: a limit sets frames aside, not
/// blocks. Returns how many rounds of [`take_and_give_back`] that is worth,
/// or `None` if a frame is refused.
fn take_large(frames: &mut impl Frames) -> Option<u64> {
    if let Some(page) = frames.alloc_large() {
        frames.free(page, PageSize::Large);
        return Some(1);
    }
    let (mut last, mut taken) = (0, 0);
    while taken < LARGE_PAGE_SIZE / FRAME_SIZE
        && let Some(frame) = frames.alloc()
    {
        chain(&mut last, frame);
        taken += 1;
    }
    while let Some(frame) = unchain(&mut last) {
        frames.free(frame, PageSize::Small);
    }
    (taken == LARGE_PAGE_SIZE / FRAME_SIZE).then_some(100)
}

/// Takes and gives back, `rounds` times, a 2 MiB page's memory and a copy of
/// a page a fork shares, both within a limit, until one is refused; returns
/// the rounds left then.
fn take_and_give_back(rounds: u64) -> u64 {
    let cell = Meter::family(2 * (LARGE_PAGE_SIZE / FRAME_SIZE + 1));
    let mut frames = cell_frames(&cell);
    let root = frames.alloc().expect("its first frame");
    let shared = frames.alloc().expect("its second");
    let copy = cell.fork(8).expect("of a family");
    frames.share(shared, PageSize::Small);
    wait_for_step(1);
    let mut left = rounds;
    while left > 0 {
        let Some(worth) = take_large(&mut frames) else {
            break;
        };
        let Some(page) = frames.alloc_copy(shared, PageSize::Small) else {
            break;
        };
        frames.undo_copy(shared, page);
        left = left.saturating_sub(worth);
    }
    wait_for_step(2);
    cell_frames(&copy).free(shared, PageSize::Small);
    frames.free(shared, PageSize::Small);
    frames.free(root, PageSize::Small);
    left
}

/// Frames a limit sets aside are never free for another CPU to take, not
/// even between being freed and being set aside again (design D5 of
/// `count-inherited-memory`): with all memory cells may take held without a
/// limit, and one more frame asked for all the time, every other CPU takes
/// and gives back 2 MiB pages and copies of shared pages within a limit.
/// The second time no whole 2 MiB block is free.
fn reserved_cells_take_large_pages_at_once() {
    beside_a_hog(false);
    beside_a_hog(true);
}

fn beside_a_hog(split_blocks: bool) {
    STEP.store(0, Ordering::SeqCst);
    DONE.store(0, Ordering::SeqCst);
    let others = crate::smp::count() as u64 - 1;
    for cpu in 1..=others {
        crate::smp::post(cpu as usize, take_and_give_back, 5_000);
    }
    let all_done = || DONE.load(Ordering::SeqCst) == others;
    while !all_done() {
        core::hint::spin_loop();
    }
    DONE.store(0, Ordering::SeqCst);
    let mut last = 0;
    if split_blocks {
        // One frame out of each whole block.
        memory::with_frames(|f| {
            let mut blocks = 0;
            while let Some(block) = f.alloc_large() {
                chain(&mut blocks, block);
            }
            while let Some(block) = unchain(&mut blocks) {
                f.free_contiguous(
                    block + FRAME_SIZE,
                    (LARGE_PAGE_SIZE / FRAME_SIZE) as usize - 1,
                );
                chain(&mut last, block);
            }
        });
    }
    let take = |last: &mut u64| memory::alloc_for_cell(1).map(|frame| chain(last, frame));
    while take(&mut last).is_some() {}
    STEP.store(1, Ordering::SeqCst);
    while !all_done() {
        take(&mut last);
        // The frames' lock goes to nobody in turn: without a pause this CPU
        // kept it from the others for up to 23 s (#710).
        for _ in 0..1000 {
            core::hint::spin_loop();
        }
    }
    let (free, kept) = memory::with_frames(|f| (f.free_frames() as u64, memory::kept_frames(f)))
        .expect("memory is set up");
    STEP.store(2, Ordering::SeqCst);
    let left: u64 = (1..=others).map(|cpu| crate::smp::join(cpu as usize)).sum();
    while let Some(frame) = unchain(&mut last) {
        memory::with_frames(|f| f.free_contiguous(frame, 1));
    }
    assert!(free >= kept, "{free} frames free, {kept} set aside or kept");
    assert_eq!(left, 0, "refused within a limit");
}

/// The most frames set aside that [`take_beside`] saw.
static MOST_ASIDE: AtomicU64 = AtomicU64::new(0);

/// Looks at what is set aside, takes a frame as a cell without a limit does
/// and room for a line of its output, and gives both back, until the step is
/// 1; returns how often it was refused. Many looks for each frame: the CPU
/// that makes the copies needs the frames' lock too, which goes to nobody in
/// turn.
fn take_beside(_: u64) -> u64 {
    let mut refused = 0;
    while STEP.load(Ordering::SeqCst) == 0 {
        for _ in 0..1000 {
            MOST_ASIDE.fetch_max(memory::RESERVE.frames(), Ordering::Relaxed);
            core::hint::spin_loop();
        }
        match memory::alloc_for_cell(1) {
            Some(frame) => {
                memory::with_frames(|f| f.free_contiguous(frame, 1));
            }
            None => refused += 1,
        }
        match memory::spare(18, 4) {
            true => memory::spared(18),
            false => refused += 1,
        }
    }
    refused
}

/// The limit of the root whose copies are made, and the frames free beside it.
const LIMIT: u64 = 56 << 20;
const SPARE: u64 = (16 << 20) / FRAME_SIZE;

/// Holds all frames cells may take but those.
fn hold_the_rest() -> u64 {
    let mut held = 0;
    while memory::free_for_cells() > LIMIT / FRAME_SIZE + SPARE {
        chain(&mut held, memory::alloc_for_cell(1).expect("free"));
    }
    held
}

fn give_back(mut held: u64) {
    while let Some(frame) = unchain(&mut held) {
        memory::with_frames(|f| f.free_contiguous(frame, 1));
    }
}

/// A cell in `host` that makes children that make children (its budget 8 of
/// them), each saying so once it can make no more.
fn bomb(host: &mut Host) -> u32 {
    let bomb = spawn(host, "asker", &[b"bomb"]);
    let budget = Quota {
        memory: LIMIT,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(bomb, budget, 8), "a budget of 8 cells");
    host.grant_kernel(bomb, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    bomb
}

fn all_done(host: &mut Host, bomb: u32) -> bool {
    let cells = host.tree().subtree(bomb).expect("live");
    let mut done = |c| host.output(c).is_some_and(|o| o.ends_with(b"done\n"));
    cells.iter().all(|&c| done(c))
}

/// Runs `copy` on this CPU, for a root of 56 MiB whose limit its copies
/// share, while the others look: at no moment is more set aside than that
/// limit, and with 16 MiB free beside it no cell without a limit is refused
/// a frame or its output.
fn copies_beside_others(what: &str, copy: impl FnOnce(&mut Host, Quota)) {
    let before = memory::RESERVE.frames();
    STEP.store(0, Ordering::SeqCst);
    MOST_ASIDE.store(before, Ordering::SeqCst);
    let held = hold_the_rest();
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, take_beside, 0);
    }
    let mut host = Host::new();
    copy(
        &mut host,
        Quota {
            memory: LIMIT,
            sockets: 64,
            ..Quota::DEFAULT
        },
    );
    drop(host);
    STEP.store(1, Ordering::SeqCst);
    let refused: u64 = (1..crate::smp::count()).map(crate::smp::join).sum();
    give_back(held);
    let most = MOST_ASIDE.load(Ordering::SeqCst) - before;
    assert!(
        most <= LIMIT / FRAME_SIZE && refused == 0,
        "{what}: {most} frames set aside, another cell refused {refused} times"
    );
    assert_eq!(memory::RESERVE.frames(), before, "{what}: given back");
}

/// The limit of a copy comes out of its parent's (spec `cell-hierarchy`,
/// budgets), so it is set aside once at every moment, not only once the copy
/// is made: for copies a cell asks for of itself and of a template, for a
/// program, and for the host's copies of a child, live or frozen.
fn a_limit_given_to_a_copy_is_set_aside_once() {
    use rhizo_cap::{Actor, Limits, Rights, Spec};
    use rhizo_control::cell::kernel;
    for _ in 0..3 {
        copies_beside_others("children of children", |host, _| {
            let bomb = bomb(host);
            while !all_done(host, bomb) {
                host.step();
            }
            assert!(host.tree().len() > 3, "it made children");
            assert!(host.kill(bomb));
        });
        copies_beside_others("each kind of child", |host, budget| {
            let template = spawn(host, "hello", &[]);
            assert!(host.freeze(template));
            let mut files = rhizo_fs::Fs::new();
            let hello = crate::cell::test_image("hello");
            files.put_file(b"/hello", hello).expect("its files");
            let argv: [&[u8]; 2] = [b"asker", b"kinds"];
            let image = crate::cell::test_image("asker");
            let asker = host
                .spawn_with_files(image, &argv, files, true, false)
                .expect("spawn asker");
            assert!(host.set_limits(asker, budget, 3), "a budget for children");
            host.grant_kernel(asker, kernel::SPAWN)
                .expect("kernel endpoint");
            host.grant(Actor::Host, asker, template, Rights::CONTROL, b"tpl")
                .expect("a control handle on the template");
            while !host.has_output(asker) || host.live() > 1 {
                host.step();
            }
            let out = "fork 0 2\nprogram 0 3\ntemplate 0 4\n";
            assert!(host.kill(asker));
            assert_eq!(ended(host, asker), (Ending::Killed, out.into()));
            assert!(host.drop_template(template));
        });
        copies_beside_others("the host's copies", |host, budget| {
            let parent = spawn(host, "idle", &[]);
            assert!(host.set_limits(parent, budget, 4), "a budget");
            let cell = spawn(host, "idle", &[]);
            let limits = Limits {
                memory: 12 << 20,
                cpu_ns: u64::MAX,
                sockets: 8,
                cells: 0,
            };
            let spec = Spec {
                limits,
                ..Spec::default()
            };
            host.place(cell, parent, spec, 0).expect("placed");
            assert_eq!(host.fork(cell, 2).map(|c| c.len()), Some(2));
            assert!(host.freeze(cell));
            host.spawn_from_template(cell, true, false).expect("a copy");
            assert!(host.kill(parent));
            assert!(host.tree().get(cell).is_none() || host.drop_template(cell));
        });
    }
}

/// What cells of another domain print is all there, while a cell makes
/// copies of itself on the other CPUs and little is free beside its limit.
fn copies_do_not_silence_another_cell() {
    let held = hold_the_rest();
    let mut host = Host::new();
    for _ in 0..4 {
        let bomb = bomb(&mut host);
        let mut other = spawn(&mut host, "hello", &[]);
        host.run(|h| {
            if h.finished(other).is_some() {
                let whole = (Ending::Exit(0), "hello from a cell\n".into());
                assert_eq!(ended(h, other), whole, "beside its copies");
                other = spawn(h, "hello", &[]);
            }
            all_done(h, bomb)
        });
        assert!(host.kill(bomb));
        host.run(|h| h.finished(other).is_some());
    }
    drop(host);
    give_back(held);
}

/// The memory a limit asks for, what is free beside it, and the 2 MiB pages
/// [`take_at_once`] takes: more than both the latter and the kernel's
/// reserve.
const ASKED: u64 = (24 << 20) / FRAME_SIZE;
const BESIDE: u64 = (2 << 20) / FRAME_SIZE;
const TAKEN: usize = 9;

/// How far what is set aside is above what is free, if it is.
fn missing() -> u64 {
    memory::with_frames(|f| {
        memory::RESERVE
            .frames()
            .saturating_sub(f.free_frames() as u64)
    })
    .expect("memory is set up")
}

/// How often [`take_at_once`] had more than is left beside the limit, so that
/// the limit did not fit meanwhile. All its pages it may never have: earlier
/// tests leave memory in pieces.
static TAKES: AtomicU64 = AtomicU64::new(0);

/// Takes pages as a cell without a limit does, many at once, and gives them
/// back, until the step is 1; returns the most frames set aside that were
/// not free meanwhile.
fn take_at_once(_: u64) -> u64 {
    let mut most = 0;
    while STEP.load(Ordering::SeqCst) == 0 {
        let (mut pages, mut count) = (0, 0);
        while count < TAKEN
            && let Some(page) = memory::alloc_for_cell(512)
        {
            chain(&mut pages, page);
            count += 1;
        }
        let competed = count as u64 * 512 > BESIDE;
        TAKES.fetch_add(u64::from(competed), Ordering::Relaxed);
        for _ in 0..4 {
            most = most.max(missing());
            pause(200);
        }
        while let Some(page) = unchain(&mut pages) {
            memory::with_frames(|f| f.free_contiguous(page, 512));
        }
        pause(2_000);
    }
    most
}

fn pause(spins: u32) {
    for _ in 0..spins {
        core::hint::spin_loop();
    }
}

/// Has `admit` take a limit of 24 MiB at least 100 times, with little free
/// beside it, while the other CPUs take what they can: at no moment is more set
/// aside than there is.
fn admitted_beside_others(what: &str, host: &mut Host, admit: impl Fn(&mut Host) -> bool) {
    let mut held = 0;
    while memory::free_for_cells() > ASKED + BESIDE {
        chain(&mut held, memory::alloc_for_cell(1).expect("free"));
    }
    STEP.store(0, Ordering::SeqCst);
    TAKES.store(0, Ordering::SeqCst);
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, take_at_once, 0);
    }
    let (mut given, mut most) = (0, 0);
    let end = now_ns() + 60_000_000_000;
    // On until another CPU had its pages in between, or nothing was tried.
    let tried = || crate::smp::count() == 1 || TAKES.load(Ordering::SeqCst) > 0;
    while (given < 100 || !tried()) && now_ns() < end {
        given += u32::from(admit(host));
        most = most.max(missing());
        pause(500);
    }
    STEP.store(1, Ordering::SeqCst);
    let theirs = (1..crate::smp::count()).map(crate::smp::join).max();
    give_back(held);
    let takes = TAKES.load(Ordering::SeqCst);
    assert!(given >= 100, "{what}: taken from it {takes} times");
    assert!(
        takes > 0 || crate::smp::count() == 1,
        "{what}: nothing taken"
    );
    let most = most.max(theirs.unwrap_or(0));
    assert_eq!(most, 0, "{what}: frames set aside that were not free");
}

/// Spec `cell-hierarchy`, reserved roots: the memory of a limit is set aside
/// under the lock that found it free, so no cell without a limit takes it
/// before the root has it, however the root comes to be.
fn a_limit_is_set_aside_as_it_is_admitted() {
    let limit = Quota {
        memory: ASKED * FRAME_SIZE,
        sockets: 8,
        ..Quota::DEFAULT
    };
    let mut host = Host::new();
    let cell = spawn(&mut host, "idle", &[]);
    admitted_beside_others("a limit", &mut host, |h| {
        let given = h.set_limits(cell, limit, 0);
        assert!(h.set_limits(cell, Quota::DEFAULT, 0));
        given
    });
    admitted_beside_others("a root", &mut host, |h| {
        let spec = Spec {
            limits: rhizo_cap::Limits {
                memory: limit.memory,
                cpu_ns: u64::MAX,
                sockets: 8,
                cells: 0,
            },
            ..Spec::default()
        };
        let given = h.place(cell, HOST, spec, 0).is_ok();
        assert!(h.set_limits(cell, Quota::DEFAULT, 0));
        given
    });
    assert!(host.set_limits(cell, limit, 0));
    admitted_beside_others("a copy", &mut host, |h| match h.fork(cell, 1) {
        Some(copy) => h.kill(copy[0]),
        None => false,
    });
    assert!(host.freeze(cell));
    admitted_beside_others("a copy of a template", &mut host, |h| {
        match h.spawn_from_template(cell, false, false) {
            Some(copy) => h.kill(copy),
            None => false,
        }
    });
    admitted_beside_others("a template restored", &mut host, |h| {
        let Some(snapshot) = h.template_snapshot(cell) else {
            return false;
        };
        match h.resume(snapshot, Resume::Eager, false, false) {
            Ok(copy) => h.kill(copy),
            Err(_) => false,
        }
    });
    assert!(host.drop_template(cell));
}

/// Spec `cell-hierarchy`, "The parent keeps its limit": children whose
/// channels others hold end while the other CPUs take what they can. At no
/// moment is more set aside than there is, and the parent is left all of its
/// limit but the room of those channels.
fn channels_of_children_that_end_stay_set_aside() {
    use crate::tests::handles::{handles_in, until_printed};
    use rhizo_cap::{Actor, Limits, Rights};
    let mut host = Host::new();
    let host = &mut host;
    let parent = spawn(host, "idle", &[]);
    let limit = Quota {
        memory: 32 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, limit, 8));
    let holder = handles_in(host, &[b"accept2"]);
    let makers = [(); 4].map(|()| {
        let args: &[&[u8]] = &[b"await", b"cell/to", b"full", b"to", b"4"];
        let maker = handles_in(host, args);
        let spec = Spec {
            limits: Limits {
                memory: 6 << 20,
                cpu_ns: u64::MAX,
                sockets: 16,
                cells: 0,
            },
            ..Spec::default()
        };
        host.place(maker, parent, spec, 0).expect("it fits");
        host.grant(Actor::Host, maker, holder, Rights::MESSAGE, b"to")
            .expect("a handle");
        until_printed(host, maker, "made 4\n");
        maker
    });
    let mut held = 0;
    while memory::free_for_cells() > BESIDE {
        chain(&mut held, memory::alloc_for_cell(1).expect("free"));
    }
    STEP.store(0, Ordering::SeqCst);
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, take_at_once, 0);
    }
    let mut most = 0;
    for maker in makers {
        assert!(host.kill(maker));
        most = most.max(missing());
        pause(20_000);
    }
    STEP.store(1, Ordering::SeqCst);
    let theirs = (1..crate::smp::count()).map(crate::smp::join).max();
    give_back(held);
    let most = most.max(theirs.unwrap_or(0));
    assert_eq!(most, 0, "frames set aside that were not free");
    let rooms = 16 * rhizo_cap::ROOM;
    let heap = host.charged_heap(parent).expect("live");
    assert!((rooms..rooms + rhizo_cap::ROOM).contains(&heap), "{heap}");
    let left = limit.memory / FRAME_SIZE - host.charged_frames(parent).expect("live");
    assert_eq!(memory::RESERVE.promised(), left);
    for id in [parent, holder] {
        assert!(host.kill(id));
    }
}
