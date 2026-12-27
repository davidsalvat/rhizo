//! Long calls cut in parts beside other CPUs.

use super::*;

/// A cell makes one long system call of each kind while the host asks for
/// the cell every 5 ms, 32 times at most: prints how long the call took, the
/// first time and the shortest, the host's longest request, and the longest
/// time between two looks (spec `scheduling`, "Long system calls give up the
/// CPU"). With several CPUs the cell runs on CPU 1 only, and a request waits
/// for it there; with one, the host waits for its own CPU.
pub(super) fn long_calls_and_the_host_that_waits() {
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
pub(super) fn a_cut_unmapping_is_whole_for_other_threads() {
    in_both_table_modes(|| cut_calls_are_whole(&[], true));
}

/// The same with `mmap`, `brk` and `mprotect`: a thread reads memory another
/// maps anew over itself and changes the permissions of, and never meets a
/// hole; new memory is whole and zero, also when the cell is saved half way.
pub(super) fn cut_mappings_are_whole_for_other_threads() {
    in_both_table_modes(|| cut_calls_are_whole(&[b"over"], true));
}

/// Code that makes a call maps other code over itself, which has none: the
/// thread runs what comes after it, however often its call was cut. Not
/// saved: loaded back, a thread makes such a call again itself (design D2 of
/// `bound-long-calls`).
pub(super) fn a_cut_call_goes_on_without_its_code() {
    cut_calls_are_whole(&[b"over", b"code"], false);
}

/// What a cut call replaced is gone for its thread too, whichever CPU went on
/// with it (spec `multi-core`, TLB coherence across CPUs): also without KPTI,
/// where a flush in the kernel reaches a cell's translations only while its
/// tables are loaded.
pub(super) fn a_cut_call_leaves_no_old_memory() {
    in_both_table_modes(|| cut_calls_are_whole(&[b"stale"], false));
}

/// The same with a file: two threads read 4 MiB at a time from one
/// descriptor, each a part of the file without a gap, while they read at
/// offsets of their own and write the file anew (spec `scheduling`, "Two
/// threads read on one descriptor").
pub(super) fn cut_reads_and_writes_are_whole_for_other_threads() {
    cut_calls_are_whole(&[b"files"], true);
}

/// `f` with KPTI off and on, where there is a choice: without it a flush in
/// the kernel reaches a cell's translations only on some CPUs' tables.
pub(super) fn in_both_table_modes(f: impl Fn()) {
    if cfg!(target_arch = "x86_64") {
        arch::user::set_kpti(false);
        f();
        arch::user::set_kpti(true);
    }
    f();
}

/// Runs `torn` with `args` while the host asks for it, until its calls were
/// often enough found cut, and with `saves` saves it every eighth time.
pub(super) fn cut_calls_are_whole(args: &[&[u8]], saves: bool) {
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
pub(super) fn fill(
    host: &mut Host,
    len: u64,
    n: u64,
    beside: Option<&crate::cell::Watched>,
) -> (u64, u64) {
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
pub(super) fn print(
    host: &mut Host,
    len: u64,
    n: u64,
    beside: Option<&crate::cell::Watched>,
) -> (u64, u64) {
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
pub(super) fn turns_until_it_ends(
    host: &mut Host,
    id: u32,
    beside: Option<&crate::cell::Watched>,
) -> u64 {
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
pub(super) fn a_cell_beside_long_calls_gets_its_turns() {
    turns_beside(fill, 32 << 20);
}

/// The same beside a cell that prints a long list of buffers with one call.
pub(super) fn a_cell_beside_long_prints_gets_its_turns() {
    turns_beside(print, 1 << 30);
}

/// `most`: the bytes a call may take, what it holds of them at once in
/// memory.
pub(super) fn turns_beside(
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
