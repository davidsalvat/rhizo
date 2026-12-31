//! Signals inside a cell (change `add-signals`): handlers entered and
//! returned from through glibc, default actions ending the cell, faults
//! and `SIGPIPE` raised by the kernel; and signals between cells.

use super::*;
use crate::cell::{Posted, drag_work_for, now_ns};
use rhizo_cap::{Actor, Egress, Error as CapError, Limits, Rights, Spec};
use rhizo_cell::quota::Quota;
use rhizo_cell::signals::Signals;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_raised_signal_runs_its_handler),
    ktest_case!(a_signal_without_a_handler_ends_the_cell),
    ktest_case!(a_handler_runs_on_the_alternate_stack),
    ktest_case!(alarm_and_itimer),
    ktest_case!(a_timer_interrupts_a_loop_at_its_tick),
    ktest_case!(a_timer_wakes_a_cell_whose_threads_all_wait),
    ktest_case!(a_timer_every_microsecond_holds_no_cpu),
    ktest_case!(glibc_handlers_behave_as_on_linux),
    ktest_case!(fault_to_handler),
    ktest_case!(a_fault_blocked_or_ignored_ends_the_cell),
    ktest_case!(a_cell_that_steps_itself_steps_nothing_else),
    #[cfg(target_arch = "x86_64")]
    ktest_case!(a_step_of_any_entry_ends_its_cell_alone),
    #[cfg(target_arch = "x86_64")]
    ktest_case!(a_step_stays_with_its_thread_in_copies),
    ktest_case!(a_loaded_snapshot_brings_no_flag_of_the_kernel),
    ktest_case!(sigpipe_default_ends),
    ktest_case!(sigpipe_ignored),
    ktest_case!(sa_restart_read),
    ktest_case!(eintr_nanosleep),
    ktest_case!(sigsuspend_and_pending),
    ktest_case!(sigtimedwait),
    ktest_case!(waits_end_as_on_linux),
    ktest_case!(a_signal_after_a_vain_wake_up_ends_the_wait),
    ktest_case!(signal_between_cells),
    ktest_case!(signal_to_suspended_cell),
    ktest_case!(signal_state_across_suspend),
    ktest_case!(a_signal_held_is_in_a_saved_file),
    ktest_case!(a_signal_is_delivered_to_one_cell_only),
    ktest_case!(a_signal_is_not_saved_without_memory),
    ktest_case!(signal_state_past_the_limit_is_counted),
    ktest_case!(signal_state_counts_once_after_a_resume),
    ktest_case!(a_senders_number_stays_in_its_domain),
    ktest_case!(an_old_number_names_no_child),
    ktest_case!(addresses_from_a_file_are_checked),
    ktest_case!(calls_a_file_makes_up_harm_only_its_cell),
    ktest_case!(a_notice_filed_before_a_resume_follows_the_cell),
    ktest_case!(signal_through_a_grant),
    ktest_case!(a_handle_descriptor_is_forked),
    ktest_case!(a_handle_descriptor_is_suspended),
    ktest_case!(a_loaded_handle_descriptor_reaches_no_cell),
    ktest_case!(a_signal_is_paid_by_its_sender, 30),
    ktest_case!(signals_stay_in_the_domain),
    ktest_case!(signal_right_grants_only_signals),
    ktest_case!(siginfo_hides_the_sender),
    ktest_case!(forged_sigreturn),
    ktest_case!(signal_frame_nowhere),
    ktest_case!(signal_storm),
    ktest_case!(host_signals_are_bounded_as_cells_are),
    ktest_case!(host_signals_at_the_memory_limit),
    ktest_case!(a_host_signal_to_a_suspended_cell_waits_for_its_resume),
    ktest_case!(syscall_fuzzer_with_handlers),
    ktest_case!(a_handler_reads_its_own_frame),
];

/// One part of `cells/c/signals.c`, alone in its cell: how it ended and
/// what it printed.
fn part(arg: &[u8]) -> (Ending, alloc::string::String) {
    part_of("signals", arg)
}

/// One part of the C program `name`, alone in its cell.
fn part_of(name: &str, arg: &[u8]) -> (Ending, alloc::string::String) {
    let mut host = Host::new();
    host.wait_unwatched();
    let id = spawn(&mut host, name, &[arg]);
    host.run(|h| h.finished(id).is_some());
    ended(&host, id)
}

/// `raise` with a handler installed: the handler runs, then the program
/// carries on after `raise` (spec `linux-abi`, delivery to handlers).
fn a_raised_signal_runs_its_handler() {
    assert_eq!(part(b"raise"), (Ending::Exit(0), "raise ok\n".into()));
}

/// `SIGUSR1` with its default action ends the cell by that signal, and
/// nothing after `raise` runs (spec `linux-abi`, default actions; `cells`, ending by a signal).
fn a_signal_without_a_handler_ends_the_cell() {
    assert_eq!(part(b"default"), (Ending::Signal(10), "raising\n".into()));
}

/// A handler installed with `SA_ONSTACK` runs on the stack `sigaltstack`
/// gave (spec `linux-abi`, delivery to handlers).
fn a_handler_runs_on_the_alternate_stack() {
    assert_eq!(part(b"altstack"), (Ending::Exit(0), "altstack ok\n".into()));
}

/// Spec `linux-abi`, "Alarm in a sleeping cell": `pause` ends with
/// `EINTR` after the handler of a 50 ms `setitimer`, between 50 and 60
/// ms later; a 10 ms timer re-arms, `getitimer` reads it, and `alarm`
/// returns the seconds left (design D3, D4). The cell checks that no timer
/// is early and prints the median of 5 tries: a loaded host that stops the
/// virtual CPU while its clock runs makes single tries late, not the median.
fn alarm_and_itimer() {
    let (ending, out) = part(b"timer");
    let n: alloc::vec::Vec<u64> = out
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|w| w.parse().ok())
        .collect();
    assert_eq!(ending, Ending::Exit(0), "{out}");
    let [slept] = n[..] else {
        panic!("timer printed {out:?}")
    };
    assert!((50..=60).contains(&slept), "{out}");
    assert!(out.ends_with("timer ok\n"), "{out}");
}

/// A loop without system calls is interrupted by its 20 ms timer at the
/// first tick after it is due (design D4), so each of 9 timers is found due
/// by one tick at most: a second one would find it not yet delivered. The
/// cell checks that none is early; the ticks are counted, not the time, as
/// a loaded host makes them late.
fn a_timer_interrupts_a_loop_at_its_tick() {
    let mut host = Host::new();
    let id = spawn(&mut host, "signals", &[b"timer-busy"]);
    host.run(|h| h.output(id) == Some(b"ready\n"));
    assert!(host.write_file(id, b"/go", b""));
    host.wait_unwatched();
    crate::prof::start();
    host.run(|h| h.finished(id).is_some());
    let due = crate::prof::stop().count(crate::prof::Count::DueTicks);
    let (ending, out) = ended(&host, id);
    assert_eq!((ending, &*out), (Ending::Exit(0), "ready\nbusy ok\n"));
    assert!((1..=9).contains(&due), "{due} ticks found a timer due");
}

/// Every part of the program, with the output Linux gives
/// (`cells/expected.rs`): `SA_SIGINFO`, masks, registers and FP state kept
/// across a handler, nested handlers, `SA_RESETHAND`, and signals between
/// threads, one of them spinning without a system call.
fn glibc_handlers_behave_as_on_linux() {
    run_expected("signals");
}

/// Faults the kernel does not resolve enter the handler of their signal
/// with the `si_code` and `si_addr` Linux gives (`cells/c/faults.c`, its
/// output as on Linux): `SIGSEGV` for an address with no page and for a
/// write to a read-only page, `SIGILL`, `SIGBUS` for an access off its
/// alignment, `SIGTRAP`, `SIGFPE` for a division by zero on x86_64, and
/// `SIGSEGV` in a second thread; a write without a reader raises
/// `SIGPIPE`, except with `MSG_NOSIGNAL` (spec `linux-abi`, faults as
/// signals and `SIGPIPE`).
fn fault_to_handler() {
    run_expected("faults");
}

/// A fault whose signal is blocked, or ignored, ends the cell as faulted
/// with the kernel's report, nothing after it running (spec `linux-abi`,
/// faults as signals).
fn a_fault_blocked_or_ignored_ends_the_cell() {
    for arg in [&b"blocked"[..], b"ignored"] {
        let (ending, text) = part_of("faults", arg);
        assert_eq!(ending, Ending::Fault, "{text}");
        assert!(text.starts_with("faulting\n"), "{text}");
        assert!(!text.contains("still here"), "{text}");
    }
}

/// Hostile: cells that trap after each of their own instructions (x86_64's
/// `RFLAGS.TF`; on AArch64 they ask for it, in vain) enter the kernel in
/// every way they can, among cells that do not: no trap comes in the
/// kernel, and none to another cell, which would end by it; with and
/// without KPTI, whose entries differ (spec `isolation`).
fn a_cell_that_steps_itself_steps_nothing_else() {
    for kpti in [false, true] {
        crate::arch::user::set_kpti(kpti);
        let mut host = Host::new();
        let ids: Vec<(u32, &str)> = (0..12)
            // One in three, so that each of 4 CPUs gets both kinds.
            .map(|i| match i % 3 {
                0 => (spawn(&mut host, "faults", &[b"step"]), "step ok\n"),
                _ => {
                    let id = spawn(&mut host, "registers", &[b"look", b"300"]);
                    (id, "registers clean\n")
                }
            })
            .collect();
        host.run(|_| false);
        for (id, out) in ids {
            let end = ended(&host, id);
            assert_eq!(end, (Ending::Exit(0), out.into()), "kpti {kpti}");
        }
    }
}

/// Hostile: cells set `RFLAGS.TF` right before each way into the kernel
/// there is (`int3`, `int1`, `int 0x80`, `sysenter`, `syscall`), also with
/// SS loaded in between, and before a plain instruction, without a handler:
/// each ends, and nothing else does.
#[cfg(target_arch = "x86_64")]
fn a_step_of_any_entry_ends_its_cell_alone() {
    for kpti in [false, true] {
        crate::arch::user::set_kpti(kpti);
        let mut host = Host::new();
        let look = spawn(&mut host, "registers", &[b"look", b"300"]);
        let ids: Vec<u32> = (b'0'..=b'9')
            .map(|k| spawn(&mut host, "faults", &[b"step_entry", &[k]]))
            .collect();
        host.run(|_| false);
        for (k, id) in ids.into_iter().enumerate() {
            let (ending, out) = ended(&host, id);
            assert_eq!(ending, Ending::Fault, "entry {k}: {out}");
            assert!(out.starts_with("stepping\n"), "entry {k}: {out}");
            assert!(!out.contains("still here"), "entry {k}: {out}");
        }
        assert_eq!(ended(&host, look).0, Ending::Exit(0), "kpti {kpti}");
    }
}

/// `snapshot` as a file, and where the flags of its thread are in it: the
/// cell holds a mark in x28 or r15 while they matter (`cells/c/faults.c`).
/// None if it does not hold it now.
fn file_and_flags(snapshot: &Snapshot) -> (Vec<u8>, Option<usize>) {
    let mark = 0x5afe_c0de_51e9_f1a6_u64.to_le_bytes();
    let register = if cfg!(target_arch = "x86_64") { 14 } else { 28 };
    let bytes = snapshot.export(&DirectMap, crate::arch::mem::crc32c);
    // The threads come before the pages: 31 registers, the thread pointer
    // and the flags. Not further on, where the program's own code has the
    // mark too.
    let at = bytes[..4096].windows(8).position(|w| w == mark);
    let at = at.map(|at| at + (31 - register + 1) * 8);
    (bytes, at)
}

fn load(host: &mut Host, bytes: Vec<u8>) -> u32 {
    let crc = crate::arch::mem::crc32c;
    let snapshot = Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid");
    let resumed = host.resume(snapshot, Resume::Eager, true, true);
    resumed.expect("memory for the cell")
}

/// A cell suspended while it steps itself goes on stepping when it comes
/// back, and so does its fork (`step` looks at the flag after each call).
#[cfg(target_arch = "x86_64")]
fn a_step_stays_with_its_thread_in_copies() {
    let mut host = Host::new();
    let mut id = spawn(&mut host, "faults", &[b"step"]);
    let mut copies = Vec::new();
    while copies.len() < 3 {
        host.step();
        let snapshot = host.suspend(id).expect("it still steps");
        let (bytes, at) = file_and_flags(&snapshot);
        id = load(&mut host, bytes.clone());
        if at.is_some_and(|at| bytes[at + 1] & 1 != 0) {
            copies.extend(host.fork(id, 1).expect("memory for a fork"));
        }
    }
    host.run(|_| false);
    copies.push(id);
    for id in copies {
        let (ending, out) = ended(&host, id);
        assert_eq!((ending, &*out), (Ending::Exit(0), "step ok\n"));
    }
}

/// Hostile: a snapshot whose thread has every flag set runs with those a
/// cell may set and no other: on x86_64 not `IOPL`, `NT`, `RF`, `VM` nor
/// `AC`; on AArch64 `NZCV` alone, so at EL0 and without a step.
fn a_loaded_snapshot_brings_no_flag_of_the_kernel() {
    let mut host = Host::new();
    let id = spawn(&mut host, "faults", &[b"flags"]);
    // Not only until it says so: its slice may end before it sleeps.
    while !host.asleep(id) {
        host.step();
    }
    assert_eq!(host.output(id), Some(&b"sleeping\n"[..]));
    let snapshot = host.suspend(id).expect("it sleeps");
    let (mut bytes, at) = file_and_flags(&snapshot);
    let at = at.expect("the mark");
    bytes[at..at + 8].fill(0xff);
    let end = bytes.len() - 4;
    let sum = crate::arch::mem::crc32c(&bytes[..end]);
    bytes[end..].copy_from_slice(&sum.to_le_bytes());
    let id = load(&mut host, bytes);
    host.run(|_| false);
    let want = if cfg!(target_arch = "x86_64") {
        "flags 0xfd7, stepped\n"
    } else {
        "flags 0xf0000000, not stepped\n"
    };
    assert_eq!(ended(&host, id), (Ending::Exit(0), want.into()));
}

/// A write to a pipe without a reader at `SIGPIPE`'s default action ends
/// the cell by `SIGPIPE` (spec `linux-abi`, `SIGPIPE`).
fn sigpipe_default_ends() {
    assert_eq!(
        part_of("faults", b"pipe_default"),
        (Ending::Signal(13), "writing\n".into())
    );
}

/// With `SIGPIPE` ignored, the write returns `EPIPE` and the cell goes on
/// (spec `linux-abi`, scenario "Ignored SIGPIPE").
fn sigpipe_ignored() {
    assert_eq!(
        part_of("faults", b"pipe_ignored"),
        (Ending::Exit(0), "writing\nepipe ok\n".into())
    );
}

/// A read of an empty pipe interrupted by a handler with `SA_RESTART` is
/// made again and returns what is written after; without it, `EINTR`
/// (spec `linux-abi`, scenario "Read restarted"). The signal comes from
/// another thread while the reader waits.
fn sa_restart_read() {
    assert_eq!(
        part_of("waits", b"restart"),
        (Ending::Exit(0), "restart ok\n".into())
    );
}

/// A 10 s `nanosleep` interrupted after 100 ms returns `EINTR` with 9 s
/// and some left (spec `linux-abi`, scenario "Sleep interrupted").
fn eintr_nanosleep() {
    assert_eq!(
        part_of("waits", b"nanosleep"),
        (Ending::Exit(0), "nanosleep ok\n".into())
    );
}

/// A blocked signal stays pending until `sigsuspend` unblocks it; with
/// nothing pending `sigsuspend`, `ppoll` with its own mask and `pause` wait
/// for a signal another thread sends, and the mask comes back after (spec
/// `linux-abi`, waiting for signals).
fn sigsuspend_and_pending() {
    assert_eq!(
        part_of("waits", b"suspend"),
        (Ending::Exit(0), "suspend ok\n".into())
    );
}

/// `sigtimedwait` takes a blocked `SIGUSR2` another thread sends, with its
/// `siginfo_t` and without its handler, and times out with `EAGAIN` (spec
/// `linux-abi`, scenario "sigtimedwait").
fn sigtimedwait() {
    assert_eq!(
        part_of("waits", b"timedwait"),
        (Ending::Exit(0), "timedwait ok\n".into())
    );
}

/// The whole program, futex and `poll` waits interrupted included, with
/// the output Linux gives (`cells/expected.rs`).
fn waits_end_as_on_linux() {
    run_expected("waits");
}

/// Spec `linux-abi`, "A signal after a wake-up in vain": input wakes a thread
/// in `pause` (on AArch64 a wait on descriptors) or `poll`, which wait for
/// none, and before its turn comes the only signal it waits for. The call
/// ends with `EINTR` all the same.
fn a_signal_after_a_vain_wake_up_ends_the_wait() {
    for call in [&b"pause"[..], b"poll"] {
        let mut host = Host::new();
        let mut files = rhizo_fs::Fs::new();
        files.host_input().expect("standard input");
        let image = crate::cell::test_image("waits");
        let argv: &[&[u8]] = &[b"waits", call];
        let id = host.spawn_with_files(image, argv, files, true, false);
        let id = id.expect("spawn");
        host.run(|h| h.output(id) == Some(b"ready\n") && h.waits(id));
        assert_eq!(host.input(id, Some(b"x")), Some(Ok(())));
        assert!(call == b"pause" || !host.waits(id), "woken, not run yet");
        assert_eq!(host.signal(id, 10), Posted::Live);
        host.run_until(now_ns() + 5_000_000_000, |h| h.finished(id).is_some());
        let out = "ready\n-1 errno 4 hits 1\n";
        assert_eq!(ended(&host, id), (Ending::Exit(0), out.into()), "{call:?}");
    }
}

/// What a child gets of its parent, `cells` below it.
fn child_spec(cells: u32) -> Spec {
    Spec {
        limits: Limits {
            memory: 24 << 20,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells,
        },
        ..Spec::default()
    }
}

/// A `peers target` cell placed under a `peers send 2` cell, once its
/// handler is in: the target's number in the sender's domain is 2. The
/// sender waits after sending, to be killed: its children end with it.
fn sender_and_target(host: &mut Host) -> (u32, u32) {
    let target = spawn(host, "peers", &[b"target"]);
    while host.output(target) != Some(b"ready\n") {
        host.step();
    }
    let sender = spawn(host, "peers", &[b"send", b"2"]);
    let quota = rhizo_cell::quota::Quota {
        memory: 64 << 20,
        ..rhizo_cell::quota::Quota::DEFAULT
    };
    assert!(host.set_limits(sender, quota, 1), "a budget");
    host.place(target, sender, child_spec(0), 0)
        .expect("placed under the sender");
    (sender, target)
}

/// What the sender prints: its child reached, and a number no cell has
/// refused.
const SENT: &str = "kill 2: 0 errno 0\nkill 42: -1 errno 3\n";

/// A cell sends `SIGTERM` to its child, whose handler gets the sender's
/// number and `SI_USER`; the child's own `kill` of its parent, on which it
/// holds no handle, is `ESRCH` (spec `linux-abi`, "A child signalled by
/// its parent" and "Parent out of reach").
fn signal_between_cells() {
    let mut host = Host::new();
    let (sender, target) = sender_and_target(&mut host);
    // Either may be the first to print.
    host.run(|h| {
        h.finished(target).is_some() && h.output(sender).is_some_and(|o| o.len() >= SENT.len())
    });
    assert_eq!(host.output(sender), Some(SENT.as_bytes()));
    assert!(host.kill(sender));
    let out = "ready\nSIGTERM from 1 uid 0 code 0\nkill parent: -1 errno 3\n";
    assert_eq!(ended(&host, target), (Ending::Exit(0), out.into()));
}

/// A signal sent to a suspended cell waits for its resume, and is posted
/// then (design D8): its handler, back with it, gets the sender's number.
/// The same whether it comes back under a new number or, in a domain that
/// has none left, under the one the signal was sent to (change
/// `bound-domain-numbers`).
fn signal_to_suspended_cell() {
    for kept in [false, true] {
        signal_while_suspended(kept);
    }
}

/// One round of [`signal_to_suspended_cell`]; `kept`: the target keeps its
/// number.
fn signal_while_suspended(kept: bool) {
    let mut host = Host::new();
    let (sender, target) = sender_and_target(&mut host);
    let snapshot = host.suspend(target).expect("suspend");
    host.run(|h| h.output(sender) == Some(SENT.as_bytes()));
    if kept {
        host.set_next_number(sender, 1 << 31);
    }
    let resumed = host
        .resume(snapshot, Resume::Eager, true, false)
        .expect("resume");
    let number = host.tree().pid(resumed);
    assert_eq!(number, Some(if kept { 2 } else { 3 }));
    host.run(|h| h.finished(resumed).is_some());
    let out = "SIGTERM from 1 uid 0 code 0\nkill parent: -1 errno 3\n";
    assert_eq!(ended(&host, resumed), (Ending::Exit(0), out.into()));
    assert!(host.kill(sender));
}

/// `snapshot`, exported and read again, as a file loaded.
fn through_a_file(snapshot: &Snapshot) -> Snapshot {
    let file = snapshot.export(&DirectMap, arch::mem::crc32c);
    Snapshot::from_bytes(file, arch::user::MACHINE, arch::mem::crc32c).expect("reads")
}

/// How long the timer of [`state`] runs, in ms.
const TIMER: &[u8] = b"400";

/// A `peers state` cell, waiting in `pause` with `SIGUSR1` pending,
/// `SIGRTMIN` queued twice and a timer armed after `now_ns()` was the
/// second value.
fn state(host: &mut Host) -> (u32, u64) {
    let before = now_ns();
    let id = ready(host, &[b"state", TIMER]);
    // In `pause`, its only wait: on descriptors on AArch64 (`ppoll`), for a
    // signal on x86_64.
    while !host.waits(id) {
        host.step();
    }
    (id, before)
}

/// What the cell prints once `SIGALRM` came: each signal delivered once,
/// after its mask let it, with its information, `SIGUSR1` on its stack.
/// All three it sent itself, and they name it by the number it had then
/// (`own`), which it still has (`now`).
const SEEN: &str = "pause -1 errno 4 early 0 alarms 1 usr1 1 rt 2 own 3 now 3 alt 1\n";
/// Resumed in place: they name it by the number it had, no cell's now.
const RESUMED_SEEN: &str = "pause -1 errno 4 early 0 alarms 1 usr1 1 rt 2 own 3 now 0 alt 1\n";
/// Loaded: they name it by the number it has now.
const LOADED_SEEN: &str = "pause -1 errno 4 early 0 alarms 1 usr1 1 rt 2 own 0 now 3 alt 1\n";
/// What a copy of it prints: its timer came, its source's signals did not.
const COPY_SEEN: &str = "pause -1 errno 4 early 0 alarms 1 usr1 0 rt 0 own 0 now 0 alt 0\n";

/// Lets `ns` pass without running a cell.
fn spin(ns: u64) {
    let until = now_ns() + ns;
    while now_ns() < until {
        core::hint::spin_loop();
    }
}

/// Everything of a cell's signals comes back with it (spec `snapshots`,
/// "Signals in snapshots"; `cells`, signals across copies): its handlers,
/// its mask, a pending signal and two queued ones with their information,
/// its alternate stack, and its timer with the time it had left, resumed
/// eagerly or lazily, or loaded from a file, after longer than the timer.
/// Its `pause` ends with `EINTR` whenever the timer is due: after the
/// thread waits in it again, or, with no time left, before it does.
fn signal_state_across_suspend() {
    for (mode, file, due) in [
        (Resume::Eager, false, false),
        (Resume::Lazy, false, false),
        (Resume::Eager, true, false),
        (Resume::Lazy, false, true),
    ] {
        let mut host = Host::new();
        let (id, before) = state(&mut host);
        if due {
            spin(400_000_000);
        }
        let mut snapshot = host.suspend(id).expect("suspend");
        let ran = now_ns() - before;
        if file {
            snapshot = through_a_file(&snapshot);
            host = Host::new();
        }
        spin(400_000_000);
        let start = now_ns();
        let resumed = host.resume(snapshot, mode, true, false).expect("resume");
        host.run(|h| h.finished(resumed).is_some());
        let took = now_ns() - start;
        let seen = if file { LOADED_SEEN } else { RESUMED_SEEN };
        assert_eq!(ended(&host, resumed), (Ending::Exit(0), seen.into()));
        // Armed after `before`, it had at least this left. Slow hosts only
        // make it later.
        let left = 400_000_000u64.saturating_sub(ran);
        assert!(left == 0 || took >= left, "{took} of {left} ns");
    }
}

/// Spec `snapshots`, "A signal held while suspended, saved": the file has
/// the `SIGTERM` the host held, so the loaded cell runs its handler, once,
/// and so does the suspended one when it is resumed. The host's own
/// signals name no sender (`SI_KERNEL`).
fn a_signal_held_is_in_a_saved_file() {
    let mut host = Host::new();
    let target = target_root(&mut host);
    let mut snapshot = host.suspend(target).expect("suspend");
    assert_eq!(host.signal(target, 15), Posted::Held);
    assert!(host.record_signals(&mut snapshot, target), "recorded");
    let file = through_a_file(&snapshot);
    for (snapshot, mode) in [(file, Resume::Eager), (snapshot, Resume::Lazy)] {
        let cell = host.resume(snapshot, mode, true, false).expect("resume");
        host.run(|h| h.finished(cell).is_some());
        one_sigterm(&host, cell, 128);
    }
    // In a bundle too.
    let target = target_root(&mut host);
    let snapshot = host.suspend(target).expect("suspend");
    assert_eq!(host.signal(target, 15), Posted::Held);
    let bundle = host.bundle(&mut [(target, snapshot)]).expect("bundle");
    let loaded = host
        .load_bundle(&bundle, &mut Binds::default())
        .expect("loads")[0];
    host.run(|h| h.finished(loaded).is_some());
    one_sigterm(&host, loaded, 128);
}

/// Spec `cells`, "A pending signal and a fork": signals sent to a cell are
/// delivered there, once, and not in its copies, a fork's or a template's,
/// nor in what a template saved and loaded starts; each has its handlers
/// and its timer (due at once from a template).
fn a_signal_is_delivered_to_one_cell_only() {
    let mut host = Host::new();
    let (id, _) = state(&mut host);
    let [copy, other] = host.fork(id, 2).expect("fork")[..] else {
        panic!("two copies");
    };
    host.run(|h| [copy, other, id].iter().all(|&c| h.finished(c).is_some()));
    for cell in [copy, other] {
        assert_eq!(ended(&host, cell), (Ending::Exit(0), COPY_SEEN.into()));
    }
    let source = alloc::format!("ready\n{SEEN}");
    assert_eq!(ended(&host, id), (Ending::Exit(0), source));
    let (template, _) = state(&mut host);
    assert!(host.freeze(template));
    let copy = host.spawn_from_template(template, true, false);
    let copy = copy.expect("a copy");
    let saved = host.template_snapshot(template).expect("saved");
    let loaded = host.resume(through_a_file(&saved), Resume::Eager, true, false);
    let loaded = loaded.expect("resume");
    host.run(|h| h.finished(copy).is_some() && h.finished(loaded).is_some());
    for cell in [copy, loaded] {
        assert_eq!(ended(&host, cell), (Ending::Exit(0), COPY_SEEN.into()));
    }
    assert!(host.drop_template(template));
}

/// Spec `snapshots`, "Saved without memory": with none left, a save that
/// needs the held signal in the snapshot is refused, and so is a resume;
/// the snapshot and the signal are as they were, and once there is memory
/// the cell runs its handler once.
fn a_signal_is_not_saved_without_memory() {
    let mut host = Host::new();
    let target = target_root(&mut host);
    let mut snapshot = host.suspend(target).expect("suspend");
    assert_eq!(host.signal(target, 15), Posted::Held);
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    host.run(|h| h.output(hog) == Some(b"exhausted\n"));
    let bytes = snapshot.heap_bytes();
    assert!(!host.record_signals(&mut snapshot, target), "no memory");
    assert_eq!(snapshot.heap_bytes(), bytes);
    let Err(mut snapshot) = host.resume(snapshot, Resume::Lazy, true, false) else {
        panic!("resumed without memory");
    };
    assert!(host.kill(hog));
    assert!(host.record_signals(&mut snapshot, target), "recorded");
    let resumed = host.resume(snapshot, Resume::Lazy, true, false);
    let resumed = resumed.expect("resume");
    host.run(|h| h.finished(resumed).is_some());
    one_sigterm(&host, resumed, 128);
}

/// A cell loaded with a limit its signal state does not fit has it counted
/// all the same: once it takes the 64 signals queued, what it holds counts
/// as in a cell whose limit held them, and nothing is given back twice.
/// Both are saved and counted asleep: what a cell has touched right after
/// it printed depends on where its slice ended.
fn signal_state_past_the_limit_is_counted() {
    let sleeps = |host: &mut Host, id| {
        while !host.asleep(id) {
            host.step();
        }
    };
    let counts = [FRAME_SIZE, 64 << 20].map(|memory| {
        let mut host = Host::new();
        let id = ready(&mut host, &[b"blocker", b"hold"]);
        sleeps(&mut host, id);
        for _ in 0..64 {
            assert_eq!(host.signal(id, 40), Posted::Live);
        }
        let mut file = through_a_file(&host.suspend(id).expect("suspend"));
        file.set_quota(Quota {
            memory,
            ..Quota::DEFAULT
        });
        let mut host = Host::new();
        let id = host.resume(file, Resume::Lazy, true, false).expect("loads");
        let loaded = host.charged_frames(id).expect("live");
        assert!(loaded * FRAME_SIZE > Signals::BYTES + 64 * Signals::QUEUED_BYTES);
        let room = Quota {
            memory: 64 << 20,
            ..Quota::DEFAULT
        };
        assert!(host.set_quota(id, room), "room to run");
        assert!(host.write_file(id, b"/end", b""));
        host.run(|h| h.output(id) == Some(b"standard 0 realtime 64\n"));
        sleeps(&mut host, id);
        let taken = host.charged_frames(id).expect("live");
        assert!(host.kill(id));
        (loaded, taken)
    });
    assert_eq!(counts[0], counts[1], "whatever its limit was");
}

/// However often a cell is suspended and resumed, or loaded from its file,
/// its signal state counts once; a signal recorded while it was suspended,
/// which makes some for a cell without any, counts too.
fn signal_state_counts_once_after_a_resume() {
    let mut host = Host::new();
    let mut id = ready(&mut host, &[b"blocker", b"hold"]);
    for _ in 0..64 {
        assert_eq!(host.signal(id, 40), Posted::Live);
    }
    let live = host.charged_heap(id).expect("live");
    let state = Signals::BYTES + Signals::THREAD_BYTES + 64 * Signals::QUEUED_BYTES;
    assert!(live >= state);
    for file in [false, true] {
        let counts = [0; 3].map(|_| {
            let mut snapshot = host.suspend(id).expect("suspend");
            if file {
                let read = through_a_file(&snapshot);
                host.drop_snapshot(&snapshot);
                snapshot = read;
            }
            let back = host.resume(snapshot, Resume::Lazy, true, false);
            id = back.expect("resume");
            host.charged_heap(id).expect("live")
        });
        // A loaded cell's files are counted anew, by what they hold.
        assert!(counts[0] >= state && counts[0] < live + state, "{counts:?}");
        assert!(file || counts[0] == live, "{counts:?} of {live}");
        assert_eq!(counts, [counts[0]; 3]);
    }
    let idle = spawn(&mut host, "idle", &[]);
    host.step();
    let live = host.charged_heap(idle).expect("live");
    let mut snapshot = host.suspend(idle).expect("suspend");
    let from_file = |snapshot: &Snapshot| {
        let mut host = Host::new();
        let id = host.resume(through_a_file(snapshot), Resume::Lazy, true, false);
        host.charged_heap(id.expect("loads")).expect("live")
    };
    let without = from_file(&snapshot);
    assert_eq!(host.signal(idle, 15), Posted::Held);
    assert!(host.record_signals(&mut snapshot, idle), "recorded");
    assert_eq!(from_file(&snapshot), without + Signals::BYTES);
    let back = host.resume(snapshot, Resume::Lazy, true, false);
    let count = host.charged_heap(back.expect("resume"));
    assert_eq!(count, Some(live + Signals::BYTES));
}

/// Spec `snapshots`, "A sender's number in another domain": a signal sent
/// by the target's parent (1) and not yet delivered names the parent where
/// it still is in the target's domain, by its number there: resumed in
/// place or loaded in a bundle with it, not loaded alone, nor once the
/// cell was made a root, live or while suspended, the signal held or
/// recorded.
fn a_senders_number_stays_in_its_domain() {
    #[derive(PartialEq, Debug)]
    enum Back {
        InPlace,
        Alone,
        Bundle,
        Moved { recorded: bool },
        MovedLive,
    }
    for (back, from) in [
        (Back::InPlace, 1),
        (Back::Alone, 0),
        // A copy's root never has the number of its source: 2, not 1.
        (Back::Bundle, 2),
        (Back::Moved { recorded: false }, 0),
        (Back::Moved { recorded: true }, 0),
        (Back::MovedLive, 0),
    ] {
        let mut host = Host::new();
        let (sender, target) = sender_and_target(&mut host);
        let mut snapshot = host.suspend(target).expect("suspend");
        host.run(|h| h.output(sender) == Some(SENT.as_bytes()));
        if back != (Back::Moved { recorded: false }) {
            assert!(host.record_signals(&mut snapshot, target), "recorded");
        }
        let cell = match back {
            Back::Bundle => {
                let parent = host.suspend(sender).expect("suspend");
                let mut members = [(sender, parent), (target, snapshot)];
                let bundle = host.bundle(&mut members).expect("bundle");
                host = Host::new();
                let loaded = host.load_bundle(&bundle, &mut Binds::default());
                loaded.expect("loads")[1]
            }
            _ => {
                if back == Back::Alone {
                    snapshot = through_a_file(&snapshot);
                    host = Host::new();
                } else if matches!(back, Back::Moved { .. }) {
                    host.reparent(target, rhizo_cap::HOST, Actor::Host)
                        .expect("a root");
                }
                let cell = host.resume(snapshot, Resume::Eager, true, false);
                let cell = cell.expect("resume");
                if back == Back::MovedLive {
                    host.reparent(cell, rhizo_cap::HOST, Actor::Host)
                        .expect("a root");
                }
                cell
            }
        };
        host.run(|h| h.finished(cell).is_some());
        let (ending, out) = ended(&host, cell);
        let want = alloc::format!("SIGTERM from {from} uid 0 code 0");
        assert_eq!(ending, Ending::Exit(0), "{back:?}");
        assert_eq!(out.lines().next(), Some(&*want), "{back:?}");
    }
}

/// Spec `snapshots`, "An old number that is a child's now": a cell with
/// signals it sent itself as number 2 of a domain, loaded alone or made a
/// root, is another number there, and its first child is number 2. Its
/// handlers see its own number, 1 again (`now 3`).
fn an_old_number_names_no_child() {
    for load in [true, false] {
        let mut host = Host::new();
        let (mut id, _) = state(&mut host);
        let parent = spawn(&mut host, "idle", &[]);
        let room = Quota {
            memory: 32 << 20,
            ..Quota::DEFAULT
        };
        assert!(
            host.set_limits(parent, room, 2),
            "the first parent's budget"
        );
        let number = |host: &Host, id| host.tree().pid(id).expect("in the tree");
        // It sent them as number 1: placed, they name it by its number too.
        host.place(id, parent, child_spec(1), 0).expect("placed");
        assert_eq!(number(&host, id), 2);
        if load {
            let file = through_a_file(&host.suspend(id).expect("suspend"));
            host = Host::new();
            id = host
                .resume(file, Resume::Eager, true, false)
                .expect("loads");
        } else {
            host.reparent(id, rhizo_cap::HOST, Actor::Host)
                .expect("a root");
        }
        assert_eq!(number(&host, id), 1);
        assert!(host.set_limits(id, room, 1), "its own budget");
        let child = spawn(&mut host, "idle", &[]);
        host.place(child, id, child_spec(0), 0).expect("placed");
        assert_eq!(number(&host, child), 2, "the old number");
        host.run(|h| h.finished(id).is_some());
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0));
        assert!(out.ends_with(SEEN), "{out}");
    }
}

/// A `peers wait how` cell saved while it waits, and loaded from its file
/// with its thread's entry in the signals section saying it waits in
/// `kind`, with that call's two `words` (format version 22).
fn loaded_waiting(host: &mut Host, how: &[u8], kind: u8, words: [u64; 2]) -> u32 {
    let id = ready(host, &[b"wait", how]);
    if how == b"spin" {
        host.step();
    } else {
        while !host.waits(id) {
            host.step();
        }
    }
    let snapshot = host.suspend(id).expect("suspend");
    let mut file = snapshot.export(&DirectMap, arch::mem::crc32c);
    file.truncate(file.len() - 4); // its checksum
    // Thread 1, whatever it waits in, with no saved mask and no alternate
    // stack, blocking SIGUSR2 alone, nothing pending.
    let entry = |b: &[u8]| {
        b[..4] == [1, 0, 0, 0]
            && b[4] < 5
            && b[5..8] == [0; 3]
            && b[8..16] == (1u64 << 11).to_le_bytes()
            && b[16..48] == [0; 32]
    };
    let mut found = (0..file.len() - 64).filter(|&at| entry(&file[at..at + 64]));
    let at = found.next().expect("the thread's entry");
    assert_eq!(found.next(), None, "only one");
    file[at + 4] = kind;
    for (i, w) in words.iter().enumerate() {
        file[at + 48 + 8 * i..][..8].copy_from_slice(&w.to_le_bytes());
    }
    let sum = arch::mem::crc32c(&file);
    file.extend_from_slice(&sum.to_le_bytes());
    let read = Snapshot::from_bytes(file, arch::user::MACHINE, arch::mem::crc32c);
    let loaded = host.resume(read.expect("reads"), Resume::Eager, true, false);
    loaded.expect("resume")
}

/// Where the kernel would write if it wrote to an address of its own.
const OURS: [u8; 128] = [0x5a; 128];

/// Spec `snapshots`, "Addresses in a waiting call": a file may name any
/// address for a sleep's time left and for the `siginfo_t` of
/// `sigtimedwait`; written as the cell's own calls write, an address of
/// the kernel gets nothing, and the cell at most an error.
fn addresses_from_a_file_are_checked() {
    let ours = alloc::boxed::Box::new(OURS);
    let at = ours.as_ptr() as u64;
    let mut host = Host::new();
    let nap = loaded_waiting(&mut host, b"nap", 1, [at, 0]);
    let take = loaded_waiting(&mut host, b"take", 3, [1 << 11, at]);
    assert_eq!(host.signal(nap, 10), Posted::Live);
    assert_eq!(host.signal(take, 12), Posted::Live);
    host.run(|h| h.finished(nap).is_some() && h.finished(take).is_some());
    let out = "nap -1 errno 4 handled 1\n";
    assert_eq!(ended(&host, nap), (Ending::Exit(0), out.into()));
    let out = "take -1 errno 14 handled 0\n";
    assert_eq!(ended(&host, take), (Ending::Exit(0), out.into()));
    assert_eq!(core::hint::black_box(&*ours), &OURS, "not written");
}

/// Spec `snapshots`, "A call its thread does not wait in": a file may say
/// that a thread that runs, or waits on a futex, waits in another call.
/// Signalled, its handler runs as without it; the kernel and another cell
/// carry on.
fn calls_a_file_makes_up_harm_only_its_cell() {
    let ours = alloc::boxed::Box::new(OURS);
    let at = ours.as_ptr() as u64;
    let mut host = Host::new();
    let other = target_root(&mut host);
    let calls = [(1, [at, 0]), (2, [0, 0]), (3, [1 << 9, at]), (4, [0, 0])];
    for (how, r) in [("spin", "0 errno 0"), ("futex", "-1 errno 4")] {
        for (kind, words) in calls {
            let id = loaded_waiting(&mut host, how.as_bytes(), kind, words);
            assert_eq!(host.signal(id, 10), Posted::Live);
            host.run(|h| h.finished(id).is_some());
            let out = alloc::format!("{how} {r} handled 1\n");
            assert_eq!(ended(&host, id), (Ending::Exit(0), out), "call {kind}");
        }
    }
    assert_eq!(core::hint::black_box(&*ours), &OURS, "not written");
    assert_eq!(host.signal(other, 15), Posted::Live);
    host.run(|h| h.finished(other).is_some());
    one_sigterm(&host, other, 128);
}

/// Cell `id`, a `peers target` resumed or loaded, ran its handler once, for
/// a `SIGTERM` with `code` and no sender, and ended by itself. (Under its
/// new number it then tries to signal cell 1.)
pub(super) fn one_sigterm(host: &Host, id: u32, code: i32) {
    let (ending, out) = ended(host, id);
    assert_eq!(ending, Ending::Exit(0));
    let handled: Vec<&str> = out.lines().filter(|l| l.contains("SIGTERM")).collect();
    let want = alloc::format!("SIGTERM from 0 uid 0 code {code}");
    assert_eq!(handled, [&*want], "{out}");
}

/// A notice filed for a suspended cell's number that the host has not
/// served when the cell is resumed under a new number reaches the resumed
/// cell (design D8): the resume renames it where the tree rekeys the cell.
fn a_notice_filed_before_a_resume_follows_the_cell() {
    let mut host = Host::new();
    let target = target_root(&mut host);
    let snapshot = host.suspend(target).expect("suspend");
    assert!(Host::file_signal(target, 15), "filed");
    let resumed = host
        .resume(snapshot, Resume::Eager, true, false)
        .expect("resume");
    assert_ne!(resumed, target, "a new number");
    host.run(|h| h.finished(resumed).is_some());
    one_sigterm(&host, resumed, 0);
}

/// What `peers grant` and `peers hold` print before sending: an `O_PATH`
/// descriptor reads nothing, and the signal right alone opens no channel.
const THROUGH: &str = "read: -1 errno 9\nobserve: -1 errno 13\ninput: -1 errno 13\n";

/// A `peers target` root, once its handler is in.
pub(super) fn target_root(host: &mut Host) -> u32 {
    let target = spawn(host, "peers", &[b"target"]);
    while host.output(target) != Some(b"ready\n") {
        host.step();
    }
    target
}

/// Spec `cell-hierarchy`, "Signals count as the sender's CPU time": the time
/// it takes to post a signal, and the end it brings, are the sender's, not
/// the target's; nobody's if the host sent it.
fn a_signal_is_paid_by_its_sender() {
    const TOOK: u64 = 200_000_000;
    let mut host = Host::new();
    let capped = super::answers::keep_weights(&mut host);
    let used = |h: &mut Host, id: u32| h.count_cpu(id).map_or(0, |c| c.ns);
    // One handles it, the other ends by it.
    let targets = [ready(&mut host, &[b"sink"]), spawn(&mut host, "idle", &[])];
    for (to, ends) in targets.into_iter().zip([false, true]) {
        let from = spawn(&mut host, "peers", &[b"send", b"2"]);
        root(&mut host, from, 40, 3);
        host.place(to, from, child(8, 0), 0).expect("number 2");
        let _ = [from, to].map(|id| used(&mut host, id)); // counted from here on
        drag_work_for(from, TOOK);
        let by = now_ns() + 60_000_000_000;
        host.run_until(by, |h| {
            used(h, from) >= TOOK && h.finished(to).is_some() == ends
        });
        assert!(used(&mut host, from) >= TOOK, "the sender's");
        assert_eq!(host.finished(to).is_some(), ends);
        if !ends {
            assert!(used(&mut host, to) < TOOK, "not the target's");
            // The host's is nobody's.
            drag_work_for(to, TOOK);
            let before = [from, to].map(|id| used(&mut host, id));
            assert_eq!(host.signal(to, 15), Posted::Live);
            assert_eq!(before, [from, to].map(|id| used(&mut host, id)));
        }
        drag_work_for(0, 0);
        assert!(host.kill(from));
    }
    assert!(host.kill(capped));
}

/// A root holding only the signal right on another domain's root sends it
/// `SIGTERM` with `pidfd_send_signal` on the handle's entry, opened with
/// `O_PATH`; the target's handler sees no sender's number. The right opens
/// no channel to observe the target or give it input (spec
/// `cell-hierarchy`, "Signal right alone").
fn signal_through_a_grant() {
    let mut host = Host::new();
    let target = target_root(&mut host);
    let holder = spawn(&mut host, "peers", &[b"grant", b"peer"]);
    host.grant(Actor::Host, holder, target, Rights::SIGNAL, b"peer")
        .expect("signal right");
    host.run(|h| h.finished(holder).is_some() && h.finished(target).is_some());
    let sent = alloc::format!("{THROUGH}pidfd_send_signal: 0 errno 0\n");
    assert_eq!(ended(&host, holder), (Ending::Exit(0), sent));
    let out = "ready\nSIGTERM from 0 uid 0 code 0\n";
    assert_eq!(ended(&host, target), (Ending::Exit(0), out.into()));
}

/// What `peers hold` prints once its descriptor is open.
fn holding() -> alloc::string::String {
    alloc::format!("{THROUGH}ready\n")
}

/// A `peers target` root and a root holding the signal right on it under
/// the label `peer`, whose entry it has opened with `O_PATH`.
fn target_and_holder(host: &mut Host) -> (u32, u32) {
    let target = target_root(host);
    let holder = spawn(host, "peers", &[b"hold", b"peer"]);
    host.grant(Actor::Host, holder, target, Rights::SIGNAL, b"peer")
        .expect("signal right");
    host.run(|h| h.output(holder) == Some(holding().as_bytes()));
    (target, holder)
}

/// A fork shares a handle's `O_PATH` descriptor in memory, as any
/// descriptor, and the copy signals through the handle it inherits.
fn a_handle_descriptor_is_forked() {
    let mut host = Host::new();
    let (target, holder) = target_and_holder(&mut host);
    let copy = host.fork(holder, 1).expect("fork")[0];
    assert!(host.write_file(copy, b"/go", b""));
    host.run(|h| h.finished(copy).is_some() && h.finished(target).is_some());
    let (ending, out) = ended(&host, copy);
    assert_eq!(ending, Ending::Exit(0));
    assert!(out.ends_with("pidfd_send_signal: 0 errno 0\n"), "{out}");
    let got = "ready\nSIGTERM from 0 uid 0 code 0\n";
    assert_eq!(ended(&host, target), (Ending::Exit(0), got.into()));
    assert!(
        host.output(holder) == Some(holding().as_bytes()),
        "still running, waiting"
    );
    assert!(host.kill(holder));
}

/// Spec `snapshots`, "Suspended with a handle's descriptor": a resumed
/// cell signals through the descriptor, by the handle it has back.
fn a_handle_descriptor_is_suspended() {
    for mode in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        let (target, holder) = target_and_holder(&mut host);
        let snapshot = host.suspend(holder).expect("suspend");
        let resumed = host.resume(snapshot, mode, true, false).expect("resume");
        assert!(host.write_file(resumed, b"/go", b""));
        host.run(|h| h.finished(resumed).is_some() && h.finished(target).is_some());
        let sent = "pidfd_send_signal: 0 errno 0\n";
        assert_eq!(ended(&host, resumed), (Ending::Exit(0), sent.into()));
        let got = "ready\nSIGTERM from 0 uid 0 code 0\n";
        assert_eq!(ended(&host, target), (Ending::Exit(0), got.into()));
    }
}

/// Spec `snapshots`, "Loaded from a file": the descriptor names a label
/// and carries no authority, so a loaded copy reaches no cell with it.
fn a_loaded_handle_descriptor_reaches_no_cell() {
    let mut host = Host::new();
    let (target, holder) = target_and_holder(&mut host);
    let snapshot = host.suspend(holder).expect("suspend");
    let loaded = host
        .resume(through_a_file(&snapshot), Resume::Eager, true, false)
        .expect("resume");
    assert!(host.write_file(loaded, b"/go", b""));
    host.run(|h| h.finished(loaded).is_some());
    let sent = "pidfd_send_signal: -1 errno 3\n";
    assert_eq!(ended(&host, loaded), (Ending::Exit(0), sent.into()));
    assert_eq!(host.output(target), Some(&b"ready\n"[..]), "not reached");
    assert!(host.kill(target));
}

const MIB: u64 = 1 << 20;

/// Every signal a cell may catch, as `peers sink` prints them: bit N - 1
/// for signal N, all but `SIGKILL`, `SIGSTOP` and glibc's 32 and 33.
const CAUGHT: u64 = !(1 << 8 | 1 << 18 | 1 << 31 | 1 << 32);

/// A child's spec: `mib` MiB, room for `cells` descendants.
fn child(mib: u64, cells: u32) -> Spec {
    Spec {
        limits: Limits {
            memory: mib * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells,
        },
        ..Spec::default()
    }
}

/// Makes cell `id` a root of `mib` MiB with room for `cells` descendants.
fn root(host: &mut Host, id: u32, mib: u64, cells: u32) {
    let quota = Quota {
        memory: mib * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(id, quota, cells), "limits of cell {id}");
}

/// A `peers` cell with `args`, once it printed `ready`.
fn ready(host: &mut Host, args: &[&[u8]]) -> u32 {
    let id = spawn(host, "peers", args);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    id
}

/// One domain of `peers` cells: a sink as its root (number 1), under it a
/// sweeper (2) and a sink (3), and under the sweeper a sink waiting for
/// every signal (4), the sweeper's only descendant.
fn swept_domain(host: &mut Host) -> [u32; 4] {
    let top = ready(host, &[b"sink"]);
    root(host, top, 40, 3);
    let sweeper = ready(host, &[b"sweep", b"4"]);
    host.place(sweeper, top, child(20, 1), 0).expect("number 2");
    let sibling = ready(host, &[b"sink"]);
    host.place(sibling, top, child(8, 0), 0).expect("number 3");
    let below = ready(host, &[b"sink", b"all"]);
    host.place(below, sweeper, child(8, 0), 0)
        .expect("number 4");
    [top, sweeper, sibling, below]
}

/// Spec `isolation`, "Two domains, same numbers": a cell of each of two
/// domains with the same numbers sends every signal to every number from
/// 1 to 1000. Only it and its descendant receive them; every other number,
/// its parent and its sibling among them, is `ESRCH`; no cell of the other
/// domain sees anything, as the handlers of every cell record.
fn signals_stay_in_the_domain() {
    let mut host = Host::new();
    let domains = [swept_domain(&mut host), swept_domain(&mut host)];
    for [_, sweeper, ..] in domains {
        assert!(host.write_file(sweeper, b"/go", b""));
    }
    let swept = alloc::format!("ready\nfailed 0 reached 0 got {CAUGHT:x}\n");
    host.run(|h| {
        domains
            .iter()
            .all(|d| h.output(d[1]) == Some(swept.as_bytes()) && h.finished(d[3]).is_some())
    });
    for [top, sweeper, sibling, below] in domains {
        let all = alloc::format!("ready\ngot {CAUGHT:x}\n");
        assert_eq!(ended(&host, below), (Ending::Exit(0), all));
        // Leaves first: a cell's descendants end with it.
        for cell in [sibling, sweeper, top] {
            assert!(host.write_file(cell, b"/end", b""));
            host.run(|h| h.finished(cell).is_some());
        }
        assert_eq!(ended(&host, sweeper), (Ending::Exit(0), swept.clone()));
        for cell in [sibling, top] {
            let nothing = (Ending::Exit(0), "ready\ngot 0\n".into());
            assert_eq!(ended(&host, cell), nothing, "cell {cell} received nothing");
        }
    }
}

/// Spec `cell-hierarchy`, "The signal right": a handle with the signal
/// right alone lets its holder send the target any signal, `SIGKILL`
/// among them, and nothing else: it cannot observe the target, give it
/// input, suspend it or end it through the tree. Revoked, the handle
/// sends nothing (`ESRCH`: the caller holds none under that label, design
/// D8, As built). A signal right that would let a confined cell reach a
/// cell of wider egress is refused, as any flow past a ceiling.
fn signal_right_grants_only_signals() {
    let mut host = Host::new();
    let target = target_root(&mut host);
    let holder = spawn(&mut host, "peers", &[b"hold", b"peer", b"9"]);
    host.grant(Actor::Host, holder, target, Rights::SIGNAL, b"peer")
        .expect("signal right");
    let held = alloc::format!("{THROUGH}ready\n");
    host.run(|h| h.output(holder) == Some(held.as_bytes()));
    let by = Actor::Cell(holder);
    assert_eq!(
        host.suspend_tree(target, by).map(|s| s.len()),
        Err(CapError::Denied),
        "no suspend"
    );
    assert_eq!(host.kill_tree(target, by), Err(CapError::Denied), "no end");
    assert!(host.write_file(holder, b"/go", b""));
    host.run(|h| h.finished(holder).is_some() && h.finished(target).is_some());
    let sent = alloc::format!("{held}pidfd_send_signal: 0 errno 0\n");
    assert_eq!(ended(&host, holder), (Ending::Exit(0), sent));
    assert_eq!(ended(&host, target), (Ending::Signal(9), "ready\n".into()));

    // Revoked before the call.
    let target = target_root(&mut host);
    let holder = spawn(&mut host, "peers", &[b"hold", b"peer"]);
    let g = host
        .grant(Actor::Host, holder, target, Rights::SIGNAL, b"peer")
        .expect("signal right");
    host.run(|h| h.output(holder) == Some(held.as_bytes()));
    host.revoke(Actor::Host, g).expect("revoked");
    assert!(host.write_file(holder, b"/go", b""));
    host.run(|h| h.finished(holder).is_some());
    let refused = alloc::format!("{held}pidfd_send_signal: -1 errno 3\n");
    assert_eq!(ended(&host, holder), (Ending::Exit(0), refused));
    assert!(host.finished(target).is_none(), "the target heard nothing");
    assert!(host.kill(target));

    // The exposure check: a flow to the cell.
    let parent = spawn(&mut host, "idle", &[]);
    root(&mut host, parent, 64, 2);
    assert!(host.set_egress(parent, Egress::Full));
    let confined = spawn(&mut host, "idle", &[]);
    let open = spawn(&mut host, "idle", &[]);
    let spec = |egress: Egress| Spec {
        egress: egress.clone(),
        ceiling: Some(egress),
        ..child(8, 0)
    };
    host.adopt(confined, parent, spec(Egress::None), Actor::Host)
        .expect("placed");
    host.adopt(open, parent, spec(Egress::Full), Actor::Host)
        .expect("placed");
    assert_eq!(
        host.grant(Actor::Host, confined, open, Rights::SIGNAL, b"x"),
        Err(CapError::Denied),
        "the confined cell would reach a wider one"
    );
    host.grant(Actor::Host, open, confined, Rights::SIGNAL, b"x")
        .expect("towards the confined cell");
    host.kill_tree(parent, Actor::Host).expect("ended");
}

/// Spec `linux-abi`, `siginfo_t` per domain: a signal through a grant
/// across domains reads `si_pid` 0 and `si_uid` 0, though its sender is
/// number 2 of its own domain.
fn siginfo_hides_the_sender() {
    let mut host = Host::new();
    let target = target_root(&mut host);
    let parent = spawn(&mut host, "idle", &[]);
    root(&mut host, parent, 64, 1);
    let holder = spawn(&mut host, "peers", &[b"grant", b"peer"]);
    host.place(holder, parent, child(24, 0), 0)
        .expect("number 2");
    host.grant(Actor::Host, holder, target, Rights::SIGNAL, b"peer")
        .expect("signal right");
    host.run(|h| h.finished(holder).is_some() && h.finished(target).is_some());
    let sent = alloc::format!("{THROUGH}pidfd_send_signal: 0 errno 0\n");
    assert_eq!(ended(&host, holder), (Ending::Exit(0), sent));
    let out = "ready\nSIGTERM from 0 uid 0 code 0\n";
    assert_eq!(ended(&host, target), (Ending::Exit(0), out.into()));
    assert!(host.kill(parent));
}

/// The forgeries of `sigframes forge` on this architecture, and what the
/// kernel must do with each (see `cells/c/sigframes.c`).
#[cfg(target_arch = "aarch64")]
const FORGERIES: &[(&str, &str)] = &[
    ("privilege", "back"),
    ("mask", "back"),
    ("pc-kernel", "segv"),
    ("pc-noncanonical", "segv"),
    ("pc-high", "segv"),
    ("sp-kernel", "segv"),
    ("sp-noncanonical", "segv"),
    ("fp-magic", "segv"),
    ("fp-size", "segv"),
    ("fp-reserved", "segv"),
    ("fp-record", "segv"),
    ("at-misaligned", "segv"),
    ("at-unmapped", "segv"),
    ("at-kernel", "segv"),
];
#[cfg(target_arch = "x86_64")]
const FORGERIES: &[(&str, &str)] = &[
    ("privilege", "back"),
    ("mask", "back"),
    ("selectors", "back"),
    ("pc-kernel", "segv"),
    ("pc-noncanonical", "segv"),
    ("pc-high", "segv"),
    ("sp-kernel", "segv"),
    ("sp-noncanonical", "segv"),
    ("fp-reserved", "segv"),
    ("fp-area", "segv"),
    ("at-misaligned", "segv"),
    ("at-unmapped", "segv"),
    ("at-kernel", "segv"),
];

/// Forged returns from handlers, in all.
const FORGED: usize = 20_000;
/// Copies of the forging cell run at once.
const BATCH: usize = 100;

/// A `sigframes forge` cell, waiting for its seed.
fn forger(host: &mut Host) -> u32 {
    let source = spawn(host, "sigframes", &[b"forge"]);
    while host.output(source) != Some(b"ready\n") {
        host.step();
    }
    source
}

/// Batch `batch` of forgeries: copies of `source`, each given its seed,
/// run until they all ended; their records.
fn forge(host: &mut Host, source: u32, batch: usize) -> Vec<crate::cell::Finished> {
    let copies = host.fork(source, BATCH).expect("copies");
    for (i, &copy) in copies.iter().enumerate() {
        let seed = alloc::format!("{}", batch * BATCH + i + 1);
        assert!(host.write_file(copy, b"/seed", seed.as_bytes()));
    }
    host.run(|h| copies.iter().all(|&c| h.finished(c).is_some()));
    host.take_finished()
}

/// Spec `isolation`, "Forged frames": `rt_sigreturn` on 20 000 frames
/// forged from fixed seeds, each in a copy of one cell, next to a cell
/// that computes. A frame the kernel refuses ends its copy with `SIGSEGV`;
/// one it loads comes back to the cell with what a cell may not set left
/// out, as the copy checks (privilege and interrupt bits, its own
/// selectors, `SIGKILL` and `SIGSTOP` never blocked). Every kind of
/// forgery is met, the neighbour computes undisturbed, and every frame of
/// memory comes back.
fn forged_sigreturn() {
    let before = memory_balance();
    forged_next_to_a_neighbour();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// The forgeries of [`forged_sigreturn`], with nothing of theirs left
/// once it returns.
fn forged_next_to_a_neighbour() {
    let mut host = Host::new();
    let neighbour = spawn(&mut host, "sigframes", &[b"neighbour"]);
    let source = forger(&mut host);
    let mut met = alloc::vec![0usize; FORGERIES.len()];
    for batch in 0..FORGED / BATCH {
        for f in forge(&mut host, source, batch) {
            let out = alloc::string::String::from_utf8_lossy(&f.output);
            let out = out.strip_prefix("ready\n").unwrap_or(&out);
            let k = FORGERIES
                .iter()
                .position(|(name, outcome)| out.starts_with(&alloc::format!("{name} {outcome}\n")))
                .unwrap_or_else(|| panic!("cell {} printed {out:?}", f.id));
            let (name, outcome) = FORGERIES[k];
            let want = match outcome {
                "back" => (Ending::Exit(0), alloc::format!("{name} back\nback ok\n")),
                _ => (Ending::Signal(11), alloc::format!("{name} segv\n")),
            };
            assert_eq!((f.ending, out.into()), want, "cell {}", f.id);
            met[k] += 1;
        }
        assert!(host.finished(neighbour).is_none(), "the neighbour runs");
    }
    for (k, (name, _)) in FORGERIES.iter().enumerate() {
        assert!(met[k] > 0, "no {name} forgery");
    }
    assert_eq!(met.iter().sum::<usize>(), FORGED);
    assert!(host.write_file(neighbour, b"/end", b""));
    host.run(|h| h.finished(neighbour).is_some());
    let undisturbed = (Ending::Exit(0), "neighbour ok\n".into());
    assert_eq!(ended(&host, neighbour), undisturbed);
    assert!(host.kill(source));
}

/// Spec `isolation`: a handler whose stack, or alternate stack, is
/// unmapped, read-only, in the kernel half or past the cell's memory limit
/// is never entered: the cell ends with `SIGSEGV` and every frame of
/// memory comes back. An alternate stack in the kernel half is refused
/// earlier, by `sigaltstack` itself (`EFAULT`): the cell is told so and
/// ends of its own accord.
fn signal_frame_nowhere() {
    let before = memory_balance();
    let mut host = Host::new();
    for stack in [&b"stack"[..], b"alt"] {
        for place in [&b"unmapped"[..], b"readonly", b"kernel", b"limit"] {
            let cell = spawn(&mut host, "sigframes", &[b"nowhere", stack, place]);
            if place == b"limit" {
                let quota = Quota {
                    memory: 8 * MIB,
                    ..Quota::DEFAULT
                };
                assert!(host.set_quota(cell, quota));
            }
            host.run(|h| h.finished(cell).is_some());
            let what = alloc::format!(
                "{} {}",
                core::str::from_utf8(stack).unwrap_or_default(),
                core::str::from_utf8(place).unwrap_or_default()
            );
            let want = if stack == b"alt" && place == b"kernel" {
                (Ending::Exit(0), "sigaltstack refused: errno 14\n".into())
            } else {
                (Ending::Signal(11), alloc::format!("{what}\n"))
            };
            assert_eq!(ended(&host, cell), want, "{what}");
        }
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Spec `isolation`, "Storm": a cell sends its child 100 000 signals
/// while the child blocks them all. Standard signals coalesce: the child
/// finds each once. Real-time ones stop at 64 with `EAGAIN`: the child
/// finds 64, the sender is refused (some real-time signals the sender
/// was not refused are dropped when the host posts them past the child's
/// queue, design As built, task 2.4). The child's kernel memory stays
/// within its limit, a cell next to them finishes, and every frame comes
/// back.
fn signal_storm() {
    let before = memory_balance();
    storm_next_to_a_neighbour();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// The storm of [`signal_storm`], with nothing of it left once it
/// returns.
fn storm_next_to_a_neighbour() {
    let mut host = Host::new();
    let storm = ready(&mut host, &[b"storm", b"2"]);
    root(&mut host, storm, 24, 1);
    let blocker = ready(&mut host, &[b"blocker"]);
    host.place(blocker, storm, child(8, 0), 0)
        .expect("number 2");
    let chatter = spawn(&mut host, "chatter", &[b"c"]);
    assert!(host.write_file(storm, b"/go", b""));
    // A line every 4096 signals: silence is a storm that is stuck.
    let storming = alloc::string::String::from("ready\n") + &"storming\n".repeat(24) + "sent ";
    let done = |h: &mut Host| {
        h.output(storm)
            .is_some_and(|o| o.starts_with(storming.as_bytes()) && o.ends_with(b"\n"))
    };
    host.run(|h| done(h) && h.finished(chatter).is_some());
    assert_eq!(ended(&host, chatter), (Ending::Exit(0), "c\nc\nc\n".into()));
    let charged = host.charged_frames(blocker).expect("live") * FRAME_SIZE;
    assert!(charged <= 8 * MIB, "the child holds {charged} bytes");
    let line =
        alloc::string::String::from_utf8_lossy(host.output(storm).expect("live")).into_owned();
    let n: alloc::vec::Vec<u32> = line
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|w| w.parse().ok())
        .collect();
    let [sent, full, other] = n[..] else {
        panic!("storm printed {line:?}")
    };
    // 100 000 tries, SIGKILL and SIGSTOP left out: 96 874 sends, 45 327
    // of them of the 29 standard signals a cell may block. The child keeps
    // each once, the ignored ones too, as they are blocked.
    assert_eq!((sent + full, other), (96_874, 0), "{line}");
    assert!(sent >= 45_327 + 64 && full > 0, "{line}");
    assert!(host.write_file(blocker, b"/end", b""));
    host.run(|h| h.finished(blocker).is_some());
    let took = "ready\nstandard 29 realtime 64\n";
    assert_eq!(ended(&host, blocker), (Ending::Exit(0), took.into()));
    assert!(host.write_file(storm, b"/end", b""));
    host.run(|h| h.finished(storm).is_some());
    assert_eq!(ended(&host, storm).0, Ending::Exit(0));
}

/// Signals from the host (design D9) take the bounds of a cell's. The
/// queue of real-time signals is charged to the cell as it fills, at most
/// 64 records (`Signals::QUEUED_BYTES` each), so the first fill may take
/// one frame more; once full, 10 000 `SIGTERM`s and 1000 real-time signals
/// take nothing, leave one `SIGTERM` and 64 real-time ones pending, and
/// every frame comes back once the cell ends.
fn host_signals_are_bounded_as_cells_are() {
    let before = memory_balance();
    {
        let mut host = Host::new();
        let blocker = ready(&mut host, &[b"blocker"]);
        let start = host.charged_frames(blocker).expect("live");
        for i in 0..rhizo_cell::signals::RT_QUEUED_MAX as u8 {
            assert_eq!(host.signal(blocker, 34 + i % 31), Posted::Live);
        }
        assert_eq!(host.signal(blocker, 15), Posted::Live);
        let full = host.charged_frames(blocker).expect("live");
        let bound = rhizo_cell::signals::RT_QUEUED_MAX as u64 * Signals::QUEUED_BYTES;
        assert!(
            full - start <= bound.div_ceil(FRAME_SIZE),
            "the full queue took {start} to {full} frames, past {bound} bytes"
        );
        for _ in 0..10_000 {
            assert_eq!(host.signal(blocker, 15), Posted::Live);
        }
        for i in 0..1000u32 {
            let sig = 34 + (i % 31) as u8;
            assert_eq!(host.signal(blocker, sig), Posted::Live);
        }
        let flooded = host.charged_frames(blocker).expect("live");
        assert_eq!(flooded, full, "nothing grew once the queue was full");
        assert!(host.write_file(blocker, b"/end", b""));
        host.run(|h| h.finished(blocker).is_some());
        let took = "ready\nstandard 1 realtime 64\n";
        assert_eq!(ended(&host, blocker), (Ending::Exit(0), took.into()));
    }
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell at its memory limit takes no real-time signal past it (each is
/// dropped, as `EAGAIN` would refuse a cell's), never more frames than its
/// limit, and no panic; `SIGKILL` still ends it, as it does a cell that
/// has no record of signals to hold one in.
fn host_signals_at_the_memory_limit() {
    let mut host = Host::new();
    let blocker = ready(&mut host, &[b"blocker"]);
    let idle = spawn(&mut host, "idle", &[]);
    host.step();
    for id in [blocker, idle] {
        let frames = host.charged_frames(id).expect("live");
        let quota = Quota {
            memory: frames * FRAME_SIZE,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(id, quota, 0), "limits of cell {id}");
    }
    let limit = host.charged_frames(blocker).expect("live");
    for i in 0..1000u32 {
        assert_eq!(host.signal(blocker, 34 + (i % 31) as u8), Posted::Live);
    }
    assert!(
        host.charged_frames(blocker).expect("live") <= limit,
        "within its limit"
    );
    for id in [blocker, idle] {
        assert_eq!(host.signal(id, 9), Posted::Live);
        host.run(|h| h.finished(id).is_some());
        assert_eq!(ended(&host, id).0, Ending::Signal(9), "cell {id}");
    }
}

/// A signal from the host to a suspended cell waits for its resume within
/// the bounds of a cell's (design D8, D9): any number of `SIGTERM`s are
/// one held signal, a real-time one is dropped, a cell gone takes none,
/// and the resumed cell's handler gets `SIGTERM` once.
fn a_host_signal_to_a_suspended_cell_waits_for_its_resume() {
    let mut host = Host::new();
    let target = target_root(&mut host);
    let snapshot = host.suspend(target).expect("suspend");
    for _ in 0..1000 {
        assert_eq!(host.signal(target, 15), Posted::Held);
    }
    assert_eq!(host.signal(target, 40), Posted::Dropped);
    assert_eq!(host.signal(9999, 15), Posted::Gone);
    let resumed = host
        .resume(snapshot, Resume::Eager, true, false)
        .expect("resume");
    host.run(|h| h.finished(resumed).is_some());
    one_sigterm(&host, resumed, 128);
}

/// Spec `isolation`, "Random calls with handlers": the fuzzer of
/// `syscall_fuzzer_cannot_hurt_the_kernel` with a handler for every
/// signal it may catch, also sending signals to itself and to anyone
/// (design D13). It gets only values and errnos, a handler runs, the cell
/// next to it finishes, and running it again leaves memory as it was.
fn syscall_fuzzer_with_handlers() {
    fn round() {
        let mut host = Host::new();
        let image = crate::cell::test_image("fuzz");
        let fuzz = host
            .spawn(image, &[b"fuzz", b"handlers"], true, false)
            .expect("spawn fuzz");
        let chatter = spawn(&mut host, "chatter", &[b"c"]);
        host.run(|_| false);
        assert_eq!(ended(&host, fuzz), (Ending::Exit(0), "fuzz ok\n".into()));
        assert_eq!(ended(&host, chatter), (Ending::Exit(0), "c\nc\nc\n".into()));
    }
    round();
    let before = memory_balance();
    round();
    assert_eq!(memory_balance(), before, "nothing leaked");
}

/// Task 3.1 of `add-signals`: a 50 ms timer fires while every thread of
/// the cell waits, one in `pause` and one in `sem_wait`, and the one that
/// takes it returns with `EINTR`; with `SIGALRM` blocked in the thread
/// waiting in `pthread_join`, the one in `pause` takes it. With several
/// CPUs the cell's threads run as a gang, whose CPUs choose its threads.
fn a_timer_wakes_a_cell_whose_threads_all_wait() {
    for arg in [&b""[..], b"blocked"] {
        let mut host = Host::new();
        host.wait_unwatched();
        let args: &[&[u8]] = if arg.is_empty() {
            &[b"timer-threads"]
        } else {
            &[b"timer-threads", arg]
        };
        let id = spawn(&mut host, "signals", args);
        host.run(|h| h.finished(id).is_some());
        assert_eq!(
            ended(&host, id),
            (Ending::Exit(0), "timer threads ok\n".into())
        );
    }
}

/// How long `parsum` takes, in ms, beside the part `storm` of `signals`
/// (`None`: alone), which the host suspends, resumes and kills meanwhile.
fn parsum_beside(storm: Option<&[u8]>) -> u64 {
    let mut host = Host::new();
    let storm = storm.map(|part| {
        let id = spawn(&mut host, "signals", &[part]);
        host.run(|h| h.output(id) == Some(b"storming\n"));
        id
    });
    let t0 = now_ns();
    let sum = spawn(&mut host, "parsum", &[b"1", b"8"]);
    let mut storm = storm;
    let mut steps = 0;
    host.run(|h| {
        steps += 1;
        h.finished(sum).is_some() || steps == 20
    });
    if let Some(id) = storm.take() {
        let snapshot = host.suspend(id).expect("the storm suspends");
        storm = Some(
            host.resume(snapshot, Resume::Eager, true, false)
                .expect("resume"),
        );
    }
    host.run(|h| h.finished(sum).is_some());
    let took = (now_ns() - t0) / 1_000_000;
    assert_eq!(ended(&host, sum).0, Ending::Exit(0));
    if let Some(id) = storm {
        assert!(host.kill(id), "the storm is killed");
    }
    took
}

/// A cell whose timer fires every microsecond, with `SIGALRM` ignored and
/// every thread in `pause`, never holds a CPU in the kernel: `parsum`
/// finishes beside it, the host suspends, resumes and kills it, and with a
/// CPU time quota it ends by it (the slices its timer takes count as its
/// time). The line printed compares `parsum`'s time with its time beside
/// a cell whose threads sleep 1 ns at a time; wall time is not asserted.
fn a_timer_every_microsecond_holds_no_cpu() {
    let alone = parsum_beside(None);
    let sleeps = parsum_beside(Some(b"sleep-storm"));
    let timer = parsum_beside(Some(b"timer-storm"));
    let line = alloc::format!(
        "(parsum alone {alone} ms, beside sleeps {sleeps} ms, beside the timer {timer} ms) "
    );
    arch::console::BootConsole.write_bytes(line.as_bytes());
    let mut host = Host::new();
    let id = spawn(&mut host, "signals", &[b"timer-storm"]);
    let quota = Quota {
        cpu_ns: 30_000_000,
        ..Quota::NONE
    };
    assert!(host.set_quota(id, quota));
    host.run(|h| h.finished(id).is_some());
    let (ending, out) = ended(&host, id);
    assert_eq!(ending, Ending::OutOfCpu, "{out}");
}

/// A handler entered on a stack page the cell shares with a fork, and had
/// read since, reads the frame the kernel wrote there (spec `multi-core`,
/// TLB coherence across CPUs): beside a cell that spins, and in a cell
/// whose other thread runs on, where there are CPUs for both. Several
/// rounds: which CPU each one comes to is not chosen.
fn a_handler_reads_its_own_frame() {
    for args in [&[&b"first-read"[..]][..], &[b"first-read", b"threads"]] {
        let mut host = Host::new();
        let id = spawn(&mut host, "signals", args);
        spawn(&mut host, "spin", &[]);
        // Runs until cell `id` printed `n` more of `c`.
        let more = |host: &mut Host, id: u32, c: u8, n: usize| {
            let printed = |o: &[u8]| o.iter().filter(|&&b| b == c).count();
            let until = host.output(id).map_or(0, printed) + n;
            host.run(|h| h.output(id).is_none_or(|o| printed(o) >= until));
            assert!(host.finished(id).is_none(), "{}", ended(host, id).1);
        };
        for _ in 0..20 {
            let copy = host.fork(id, 1).expect("fork")[0];
            // The second dot follows a read of the whole stack.
            more(&mut host, id, b'.', 2);
            // With one CPU, another cell's tables are loaded then.
            more(&mut host, copy, b'.', 1);
            assert_eq!(host.signal(id, 10), Posted::Live);
            more(&mut host, id, b'!', 1);
            assert!(host.kill(copy));
        }
    }
}
