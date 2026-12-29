//! Isolation under attack (H13, spec `isolation`).

use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(hostile_pointers_get_efault),
    ktest_case!(cell_cannot_write_kernel_memory),
    ktest_case!(a_cell_keeps_its_own_selectors),
    ktest_case!(syscall_fuzzer_cannot_hurt_the_kernel),
    ktest_case!(syscall_storm_does_not_starve_others),
    ktest_case!(memory_hog_is_refused_and_others_run),
    ktest_case!(fresh_memory_never_holds_another_cells_data, 32),
    ktest_case!(names_cannot_fill_kernel_memory, 91),
    ktest_case!(long_working_paths_are_refused, 40),
    ktest_case!(output_cannot_fill_kernel_memory),
    ktest_case!(output_not_kept_is_counted),
    ktest_case!(growths_at_once_share_what_is_spare),
    ktest_case!(copies_of_names_cannot_fill_kernel_memory),
    ktest_case!(shared_read_only_pages_stay_shared_after_mprotect),
    ktest_case!(cells_of_two_hosts_keep_their_memory_apart),
];

fn hostile_pointers_get_efault() {
    assert_no_leak("hostile_ptrs");
}

fn cell_cannot_write_kernel_memory() {
    let report = run_expected("poke_kernel");
    assert!(
        report.contains("address 0xffff800000000000: write"),
        "{report}"
    );
    run_expected("hello");
}

/// On x86_64 a cell finds the same selectors of privilege 3 (`cs` 0x33,
/// `ss` 0x2b) however the kernel came back to it: by `SYSRET` after a
/// system call or by `IRETQ` after a signal handler (`sigframes
/// selectors` says why that return is by `IRETQ`). On AArch64 there is
/// nothing to see.
fn a_cell_keeps_its_own_selectors() {
    let want = if cfg!(target_arch = "x86_64") {
        "system call: cs 0x33 ss 0x2b\nsignal return: cs 0x33 ss 0x2b\n"
    } else {
        ""
    };
    let mut host = Host::new();
    let id = spawn(&mut host, "sigframes", &[b"selectors"]);
    host.run(|h| h.finished(id).is_some());
    let (ending, output) = ended(&host, id);
    // The first line names the CPU, which the expectation does not.
    let seen = output.split_once('\n').map_or("", |(_, rest)| rest);
    assert_eq!((ending, seen), (Ending::Exit(0), want), "{output}");
}

/// Twenty thousand random system calls next to a well-behaved cell: the
/// fuzzer gets only values and errnos, the other cell finishes, and running
/// it again leaves memory as it was.
fn syscall_fuzzer_cannot_hurt_the_kernel() {
    fn round() {
        let mut host = Host::new();
        let image = crate::cell::test_image("fuzz");
        let fuzz = host
            .spawn(image, &[b"fuzz"], true, false)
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

/// A cell that never stops making the calls that once took the kernel a
/// step per page of their range: the others still get the CPU. Both share
/// the boot CPU (the host steps), and `hello` starts only once `storm` has
/// printed, so it runs while the storm does.
fn syscall_storm_does_not_starve_others() {
    let mut host = Host::new();
    let storm = spawn(&mut host, "storm", &[]);
    while host.output(storm) != Some(&b"storm\n"[..]) {
        host.step();
    }
    let hello = spawn(&mut host, "hello", &[]);
    while host.finished(hello).is_none() {
        host.step();
    }
    assert_eq!(
        ended(&host, hello),
        (Ending::Exit(0), "hello from a cell\n".into())
    );
    assert!(host.finished(storm).is_none(), "the storm still runs");
    assert!(host.kill(storm));
}

/// A cell takes every frame it can: it is refused (`ENOMEM`), the cell
/// beside it finishes, and every frame comes back.
fn memory_hog_is_refused_and_others_run() {
    let before = memory_balance();
    let mut host = Host::new();
    let hog = spawn(&mut host, "hog", &[]);
    let chatter = spawn(&mut host, "chatter", &[b"c"]);
    host.run(|_| false);
    assert_eq!(ended(&host, hog), (Ending::Exit(0), "exhausted\n".into()));
    assert_eq!(ended(&host, chatter), (Ending::Exit(0), "c\nc\nc\n".into()));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
    run_expected("hello");
}

/// Memory a cell is given never holds another cell's data: not when it
/// starts, not in a forked child, not after a resume (eager or lazy), each
/// right after another cell filled frames with a pattern and freed them.
/// And what an ended cell mapped is mapped for no one.
fn fresh_memory_never_holds_another_cells_data() {
    fn dirty(host: &mut Host) {
        let id = spawn(host, "scrub", &[b"dirty"]);
        host.run(|h| h.finished(id).is_some());
        assert_eq!(ended(host, id), (Ending::Exit(0), "dirty\n".into()));
    }
    fn ready(host: &mut Host) -> u32 {
        let id = spawn(host, "scrub", &[]);
        while host.output(id) != Some(b"ready\n") {
            host.step();
        }
        id
    }
    fn zero(host: &mut Host, ids: &[u32]) {
        host.run(|_| false);
        for &id in ids {
            let (ending, out) = ended(host, id);
            assert_eq!(ending, Ending::Exit(0), "{out}");
            assert!(out.ends_with("zero ok\n"), "{out}");
        }
    }
    let mut host = Host::new();
    dirty(&mut host);
    let fresh = ready(&mut host);
    zero(&mut host, &[fresh]);

    dirty(&mut host);
    let parent = ready(&mut host);
    let child = host.fork(parent, 1).expect("fork")[0];
    zero(&mut host, &[parent, child]);

    for mode in [Resume::Eager, Resume::Lazy] {
        let id = ready(&mut host);
        let snapshot = host.suspend(id).expect("suspend");
        dirty(&mut host);
        let resumed = host.resume(snapshot, mode, true, true).expect("resume");
        zero(&mut host, &[resumed]);
    }

    dirty(&mut host);
    let peek = spawn(&mut host, "peek", &[]);
    host.run(|_| false);
    let (ending, report) = ended(&host, peek);
    assert_eq!(ending, Ending::Fault, "the ended cell's mapping is gone");
    assert!(report.contains("address 0x400000000000: read"), "{report}");
}

/// After a fork, read-only pages are shared: a cell that makes one writable
/// and writes it gets its own copy; the others keep theirs.
fn shared_read_only_pages_stay_shared_after_mprotect() {
    let mut host = Host::new();
    let parent = spawn(&mut host, "rewrite", &[]);
    while host.output(parent) != Some(b"ready\n") {
        host.step();
    }
    let mut ids = host.fork(parent, 2).expect("fork");
    ids.push(parent);
    host.run(|_| false);
    for id in ids {
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        assert!(out.ends_with("own ok\n"), "{out}");
    }
}

/// Cells make directories until refused. Next to a cell that takes all the
/// memory it can, names are refused once only the kernel's reserve is left
/// (names live in the kernel heap, which panics if it cannot grow); alone,
/// each cell stops at its own limit on files. All end, the kernel keeps
/// running, and every frame comes back.
fn names_cannot_fill_kernel_memory() {
    fn namers(host: &mut Host, n: usize) -> Vec<u32> {
        let image = crate::cell::test_image("namer");
        (0..n)
            .map(|_| {
                host.spawn(image, &[b"namer"], true, false)
                    .expect("spawn namer")
            })
            .collect()
    }
    let before = memory_balance();
    let mut host = Host::new();
    let mut ids = namers(&mut host, 4);
    let hog = spawn(&mut host, "hog", &[]);
    host.run(|_| false);
    assert_eq!(ended(&host, hog), (Ending::Exit(0), "exhausted\n".into()));
    ids.extend(namers(&mut host, 4));
    host.run(|_| false);
    for id in ids {
        assert_eq!(ended(&host, id), (Ending::Exit(0), "names full\n".into()));
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
    run_expected("hello");
}

/// Spec `linux-abi`, "A path too long to give": cells whose working
/// directory has one ask for it.
fn long_working_paths_are_refused() {
    let mut host = Host::new();
    let ids = [(); 8].map(|()| spawn(&mut host, "namer", &[b"deep"]));
    let own = rhizo_cell::quota::Quota {
        memory: 2400 << 10,
        ..rhizo_cell::quota::Quota::DEFAULT
    };
    assert!(ids.iter().all(|&id| host.set_quota(id, own)));
    host.run(|h| ids.iter().all(|&id| h.asleep(id)));
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    host.run(|h| h.output(hog).is_some_and(|o| !o.is_empty()));
    assert!(ids.iter().all(|&id| host.wake(id)));
    host.run(|h| ids.iter().all(|&id| h.finished(id).is_some()));
    for id in ids {
        assert_eq!(ended(&host, id), (Ending::Exit(0), "names full\n".into()));
    }
}

/// Hostile (spec `isolation`, "Loud cells with no memory left"): beside a
/// cell that took all the memory it could, cells print 1 MiB each, far more
/// in all than the kernel keeps for itself, and stay. The kernel still has
/// memory for its own work, a cell that prints little loses nothing, and what
/// the others lose is counted.
fn output_cannot_fill_kernel_memory() {
    let mut host = Host::new();
    // Memory for the printing cells to start in, given back below.
    let room = spawn(&mut host, "ballast", &[b"all", b"6", b"hold"]);
    let quiet = spawn(&mut host, "ballast", &[b"all", b"1", b"hold"]);
    let own = rhizo_cell::quota::Quota {
        memory: 4 << 20, // set aside for it: it can wake
        ..rhizo_cell::quota::Quota::DEFAULT
    };
    assert!(host.set_quota(quiet, own));
    host.run(|h| h.asleep(room) && h.asleep(quiet));
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    host.run(|h| h.output(hog).is_some_and(|o| !o.is_empty()));
    assert!(host.kill(room));
    let mut printers = Vec::new();
    for _ in 0..24 {
        let image = crate::cell::test_image("spill");
        let mut files = rhizo_fs::Fs::new();
        files
            .put_file(b"/spill", &[b'x'; 64 << 10])
            .expect("its file");
        let argv: &[&[u8]] = &[b"spill", b"16", b"hold"];
        let id = host.spawn_with_files(image, argv, files, true, false);
        printers.push(id.expect("spawn spill"));
    }
    host.run(|h| printers.iter().all(|&id| h.asleep(id)));
    // As a table of the kernel's that grows: it cannot fail.
    drop(core::hint::black_box(Vec::<u8>::with_capacity(2 << 20)));
    // What the last refused growths left of the loud cells' half.
    let mut rest = Vec::new();
    while memory::spare(FRAME_SIZE, 2) {
        memory::spared(FRAME_SIZE);
        rest.push(Vec::<u8>::with_capacity(FRAME_SIZE as usize));
    }
    assert!(host.wake(quiet));
    host.run(|h| h.finished(quiet).is_some());
    assert_eq!(
        ended(&host, quiet),
        (Ending::Exit(0), "filled\nchecked\n".into())
    );
    // What the loud ones lost is counted, though each printed no more than
    // the kernel keeps of one cell.
    let mut lost = 0;
    for &id in &printers {
        let taken = host.take_output(id).expect("it is live");
        assert_eq!(taken.bytes.len() + taken.lost as usize, 1 << 20);
        lost += taken.lost;
    }
    assert!(lost > 0, "not all of it fits");
}

/// What a cell prints past what the kernel keeps is counted (spec
/// `isolation`, "Captured output leaves the kernel memory"), for each take
/// from a cell that runs, and once it ended.
fn output_not_kept_is_counted() {
    const PRINTED: usize = 17 * (64 << 10);
    let mut host = Host::new();
    let mut spill = |then: &[u8]| {
        let mut files = rhizo_fs::Fs::new();
        files
            .put_file(b"/spill", &[b'x'; 64 << 10])
            .expect("its file");
        let argv: &[&[u8]] = &[b"spill", b"17", then];
        let image = crate::cell::test_image("spill");
        let id = host.spawn_with_files(image, argv, files, true, false);
        id.expect("spawn spill")
    };
    let (stays, ends) = (spill(b"hold"), spill(b"end"));
    host.run(|h| h.asleep(stays) && h.finished(ends).is_some());
    let f = host.finished(ends).expect("it ended");
    assert_eq!(f.output.len() + f.lost as usize, PRINTED);
    assert!(f.output.len() <= 1 << 20, "{}", f.output.len());
    let taken = host.take_output(stays).expect("it is live");
    assert_eq!(taken.bytes.len() + taken.lost as usize, PRINTED);
    assert!(taken.bytes.len() <= 1 << 20, "{}", taken.bytes.len());
    assert_eq!(host.take_output(stays), Some(Default::default()));
}

/// Two captures that grow at once, each to two thirds of the memory to
/// spare: the second is refused until the first has taken its part, or
/// given it up.
fn growths_at_once_share_what_is_spare() {
    let part = (memory::free_bytes() - (8 << 20)) / 3 * 2;
    assert!(memory::spare(part, 2), "the first");
    assert!(!memory::spare(part, 2), "the second meanwhile");
    memory::spared(part);
    assert!(memory::spare(part, 2), "the second after it");
    memory::spared(part);
    // All but half the reserve: nothing is left counted.
    let all = memory::free_bytes() - (4 << 20);
    assert!(memory::spare(all, 2), "all of it");
    memory::spared(all);
}

/// Hostile (spec `isolation`, "Copies of shared files ask for memory"):
/// copies of a cell with all the names it may have each remove one, on every
/// CPU, which gives each tables and a directory of its own. The kernel
/// refuses what does not fit, spends none of its reserve on them and keeps
/// running; those refused end without a copy, and every frame comes back.
fn copies_of_names_cannot_fill_kernel_memory() {
    // A cell that makes a directory and a file when woken, in memory set
    // aside for it.
    let maker = |host: &mut Host| {
        let id = spawn(host, "namer", &[b"make"]);
        let own = rhizo_cell::quota::Quota {
            memory: 1 << 20,
            ..rhizo_cell::quota::Quota::DEFAULT
        };
        assert!(host.set_quota(id, own));
        host.run(|h| h.asleep(id));
        id
    };
    let makes = |host: &mut Host, id| {
        assert!(host.wake(id));
        host.run(|h| h.finished(id).is_some());
        let made = (Ending::Exit(0), "ready\nmade\n".into());
        assert_eq!(ended(host, id), made);
    };
    // What the kernel makes once.
    let mut host = Host::new();
    let first = maker(&mut host);
    makes(&mut host, first);
    drop(host);
    run_expected("hello");
    let before = memory_balance();
    let mut host = Host::new();
    let id = spawn(&mut host, "namer", &[b"change"]);
    host.run(|h| h.output(id).is_some_and(|o| !o.is_empty()));
    let ids = host.fork(id, 200).expect("fork namer");
    // Its memory is set aside: the copies take none of it.
    let reserved = maker(&mut host);
    assert!(host.kill(id));
    // Every copy has the pages it writes before any changes a file: from
    // here on memory goes to the copies of files alone, and none may end.
    host.run(|h| {
        let waits = |&c: &u32| {
            assert!(h.finished(c).is_none(), "cell {c} ended before");
            h.output(c) == Some(b"ready\n") && h.asleep(c)
        };
        ids.iter().chain([&reserved]).all(waits)
    });
    // All but 24 MiB is taken: a copy takes about 200 KiB.
    let rest = memory::free_for_cells() * FRAME_SIZE - (24 << 20);
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    let own = rhizo_cell::quota::Quota {
        memory: rest,
        ..rhizo_cell::quota::Quota::DEFAULT
    };
    assert!(host.set_quota(hog, own));
    host.run(|h| h.output(hog) == Some(b"exhausted\n"));
    for &c in &ids {
        assert!(host.wake(c));
    }
    let mut lowest = u64::MAX;
    let ready = b"ready\n".len();
    host.run(|h| {
        lowest = lowest.min(memory::free_bytes());
        let mut over = |c| h.finished(c).is_some() || h.output(c).is_some_and(|o| o.len() > ready);
        ids.iter().all(|&c| over(c))
    });
    let (mut removed, mut refused) = (0, 0);
    for &c in &ids {
        match host.output(c).map(|o| &o[ready..]) {
            Some(b"removed\n") => removed += 1,
            Some(b"refused\n") => refused += 1,
            _ => panic!("cell {c}: {:?}", host.finished(c).map(|f| f.ending)),
        }
    }
    assert!(
        removed > 0 && refused > 0,
        "{removed} removed, {refused} refused"
    );
    makes(&mut host, reserved);
    let reserve =
        memory::with_frames(|f| memory::kept_frames(f) * FRAME_SIZE).expect("memory is set up");
    // The kernel's own small needs may take a little of it; a copy takes
    // more.
    assert!(
        lowest + (128 << 10) >= reserve,
        "{lowest} bytes free, of a reserve of {reserve}"
    );
    drop(ids);
    drop(host); // ends them all, with no memory left
    assert_eq!(memory_balance(), before, "every frame came back");
    run_expected("hello");
}

/// Two hosts alive at once, a cell of the same executable in each, on one
/// CPU by turns: each still reads what it wrote (spec `cells`, "Cells of two
/// hosts").
fn cells_of_two_hosts_keep_their_memory_apart() {
    let (mut one, mut other) = (Host::new(), Host::new());
    let mine = spawn(&mut one, "same_addr", &[b"1"]);
    let theirs = spawn(&mut other, "same_addr", &[b"2"]);
    while one.step() | other.step() {}
    let fine = (Ending::Exit(0), "own value ok\n".into());
    assert_eq!(ended(&one, mine), fine);
    assert_eq!(ended(&other, theirs), fine);
}
