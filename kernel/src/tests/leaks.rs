//! Cross-cell leaks (change `close-cross-cell-leaks`).

use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(sysinfo_shows_a_cell_only_itself),
    ktest_case!(ephemeral_ports_do_not_show_other_cells_binds),
    ktest_case!(socket_numbers_do_not_show_other_cells_sockets),
    ktest_case!(memory_pressure_keeps_the_pages_other_cells_map),
    ktest_case!(cells_run_alike_with_and_without_kpti),
    ktest_case!(threads_racing_on_several_cpus_cannot_hurt_the_kernel, 42),
    ktest_case!(a_call_never_moves_to_a_file_put_in_its_place, 40),
    ktest_case!(flags_a_cell_sets_stay_in_the_cell),
    ktest_case!(registers_a_cell_writes_do_not_reach_the_next),
    ktest_case!(a_copy_changing_its_thread_pointer_leaves_its_siblings),
    #[cfg(target_arch = "x86_64")]
    ktest_case!(a_cell_moves_no_segment),
    ktest_case!(registers_the_kernel_does_not_switch_trap),
    #[cfg(target_arch = "x86_64")]
    ktest_case!(a_pending_x87_error_stays_with_its_cell),
    #[cfg(target_arch = "x86_64")]
    ktest_case!(a_cell_has_no_descriptor_table),
    ktest_case!(one_page_mapped_without_end_cannot_stop_the_kernel, 41),
    ktest_case!(hardware_entropy_works_where_present),
    ktest_case!(no_two_cells_draw_the_same_random_bytes),
];

/// Every other test runs with KPTI on (design D1 of `add-kpti`); the
/// kernel without it, as most CPUs run it, behaves the same: system calls,
/// faults, forks (copy-on-write flushes) and switches between cells.
fn cells_run_alike_with_and_without_kpti() {
    for kpti in [false, true] {
        arch::user::set_kpti(kpti);
        run_expected("abi");
        run_expected("fault_kernel");
        let mut host = Host::new();
        let parent = spawn(&mut host, "rewrite", &[]);
        let other = spawn(&mut host, "chatter", &[b"c"]);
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
        assert_eq!(ended(&host, other), (Ending::Exit(0), "c\nc\nc\n".into()));
    }
}

/// Hostile (finding S24): `sysinfo` shows a cell its own memory limit and
/// use, and its own threads; a neighbour taking 16 MiB changes nothing in
/// it (it showed the kernel's free memory before).
fn sysinfo_shows_a_cell_only_itself() {
    use rhizo_cell::quota::Quota;
    let mut host = Host::new();
    let observer = spawn(&mut host, "observer", &[b"memory"]);
    let quota = Quota {
        memory: 32 << 20,
        ..Quota::NONE
    };
    assert!(host.set_quota(observer, quota));
    let neighbour = neighbour_meanwhile(&mut host, observer, &[b"neighbour", b"16", b"0"]);
    assert_eq!(
        ended(&host, neighbour),
        (Ending::Exit(0), "holding\n".into())
    );
    assert_eq!(
        ended(&host, observer),
        (
            Ending::Exit(0),
            "ready\nmemory total=32 change=0 procs=1\n".into()
        )
    );
}

/// Runs `observer` to its `ready`, then a neighbour `observer` with `argv`
/// to its `holding`, then the observer to its end while the neighbour
/// holds what it took, then the neighbour to its end; returns the
/// neighbour. The host takes turns: cells share no loopback network to
/// meet on (design D5 of `add-cell-hierarchy`).
fn neighbour_meanwhile(host: &mut Host, observer: u32, argv: &[&[u8]]) -> u32 {
    while host.output(observer) != Some(b"ready\n") {
        host.step();
    }
    let neighbour = spawn(host, "observer", argv);
    while host.output(neighbour) != Some(b"holding\n") {
        host.step();
    }
    assert!(host.wake(observer));
    host.run(|h| h.finished(observer).is_some());
    assert!(host.wake(neighbour));
    host.run(|_| false);
    neighbour
}

/// Hostile (finding S25): the ephemeral ports a cell gets do not show how
/// many other cells took. A neighbour binds 100 between the observer's
/// two binds; the observer's ports are one apart (102 with the one counter
/// all cells shared before).
fn ephemeral_ports_do_not_show_other_cells_binds() {
    let mut host = Host::new();
    let observer = spawn(&mut host, "observer", &[b"ports"]);
    let neighbour = neighbour_meanwhile(&mut host, observer, &[b"neighbour", b"0", b"100"]);
    assert_eq!(
        ended(&host, neighbour),
        (Ending::Exit(0), "holding\n".into())
    );
    assert_eq!(
        ended(&host, observer),
        (Ending::Exit(0), "ready\nports +1\n".into())
    );
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// Hostile (change `socket-numbers-per-cell`): the inode numbers a cell
/// reads for its sockets, from `fstat` and `statx`, are the same whatever
/// sockets a cell of another domain opened before its first or between its
/// two (they were places in the kernel's one table of sockets).
fn socket_numbers_do_not_show_other_cells_sockets() {
    let seen = |before: bool, between: bool| {
        let mut host = Host::new();
        let others = |host: &mut Host| {
            let id = super::handles::handles_in(host, &[b"sockets", b"5"]);
            super::handles::until_printed(host, id, "open\n");
            id
        };
        let first = before.then(|| others(&mut host));
        let observer = spawn(&mut host, "observer", &[b"sockets"]);
        host.run_to_pause(observer, b"ready", Pause::Waits)
            .unwrap_or_else(|why| panic!("{why}"));
        let second = between.then(|| others(&mut host));
        assert!(host.wake(observer));
        host.run(|h| h.finished(observer).is_some());
        for id in [first, second].into_iter().flatten() {
            assert_ne!(host.domain(id), host.domain(observer));
            assert!(host.kill(id));
        }
        ended(&host, observer)
    };
    let alone = seen(false, false);
    assert_eq!(alone.0, Ending::Exit(0), "{}", alone.1);
    for (before, between) in [(true, false), (false, true), (true, true)] {
        let beside = seen(before, between);
        assert_eq!(alone, beside, "before {before}, between {between}");
    }
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// Cell `name` with `argv` and one file at `path`: a page of a library the
/// host published. Returns it and what to withdraw.
fn with_public_page(
    host: &mut Host,
    name: &str,
    argv: &[&[u8]],
    path: &[u8],
) -> (u32, Vec<rhizo_fs::Page>) {
    let mut files = rhizo_fs::Fs::new();
    let mut page = [0u8; 4096];
    page[..4].copy_from_slice(b"\x7fELF");
    files.put_file(path, &page).expect("file");
    let pages = crate::cell::publish_files(&mut files);
    let image = crate::cell::test_image(name);
    let cell = host.spawn_with_files(image, argv, files, true, false);
    (cell.expect("spawn"), pages)
}

/// Hostile (finding S26): a cell that takes memory until refused makes the
/// kernel drop the published pages no cell maps, but not the page another
/// cell maps (it emptied the whole page cache before: a flush any cell
/// could make). Every frame comes back.
fn memory_pressure_keeps_the_pages_other_cells_map() {
    let before = memory_balance();
    assert_eq!(crate::cell::kept_pages(), 0);
    let mut host = Host::new();
    let (user, pages) = with_public_page(&mut host, "observer", &[b"observer", b"page"], b"/page");
    while host.output(user) != Some(b"mapped\n") {
        host.step();
    }
    assert_eq!(crate::cell::kept_pages(), 1);
    let hog = spawn(&mut host, "hog", &[]);
    while host.output(hog) != Some(b"exhausted\n") {
        host.step();
    }
    assert_eq!(
        crate::cell::kept_pages(),
        1,
        "the page another cell maps stays kept"
    );
    assert!(host.wake(user));
    host.run(|_| false);
    assert_eq!(ended(&host, hog), (Ending::Exit(0), "exhausted\n".into()));
    assert_eq!(
        ended(&host, user),
        (Ending::Exit(0), "mapped\npage ok\n".into())
    );
    drop(host);
    crate::cell::withdraw_pages(&pages);
    drop(pages);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Hostile threads on several CPUs (spec `isolation`, `multi-core`):
/// `racer` cells unmap memory other threads are copying through the
/// kernel, unmap a word a thread waits on, end while their threads are in
/// system calls, and flip a page read-only under a writer. Each ends as its
/// race allows, a cell next to them finishes, the kernel keeps running and
/// every frame comes back.
fn threads_racing_on_several_cpus_cannot_hurt_the_kernel() {
    let before = memory_balance();
    let mut host = Host::new();
    let races = ["io", "futex", "exit", "protect"].map(|race| {
        let id = spawn(&mut host, "racer", &[race.as_bytes()]);
        (race, id)
    });
    let other = spawn(&mut host, "hello", &[]);
    host.run(|_| false);
    for (race, id) in races {
        let (ending, out) = ended(&host, id);
        match race {
            "exit" => assert_eq!(ending, Ending::Exit(3), "{race}: {out}"),
            // The writer may hit the page while it is read-only.
            "protect" if ending == Ending::Fault => {}
            _ => assert_eq!(
                (ending, out.as_str()),
                (Ending::Exit(0), alloc::format!("{race} ok\n").as_str()),
                "{race}"
            ),
        }
    }
    assert_eq!(ended(&host, other).0, Ending::Exit(0));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Threads replace the descriptor of another's write while it waits, is
/// woken and enters the kernel again on another CPU (`racer replace`; the
/// cell lock is what puts the two calls in an order): no byte of it reaches
/// the file put there.
fn a_call_never_moves_to_a_file_put_in_its_place() {
    let mut host = Host::new();
    let id = spawn(&mut host, "racer", &[b"replace"]);
    host.run(|_| false);
    assert_eq!(ended(&host, id), (Ending::Exit(0), "replace ok\n".into()));
}

/// A cell that spins with the direction and alignment-check flags set
/// (x86_64) is interrupted many times: the kernel's own code runs with
/// them clear, so its copies go forwards and SMAP stays on, and the cells
/// around it, which the kernel copies data for, are unharmed.
fn flags_a_cell_sets_stay_in_the_cell() {
    let mut host = Host::new();
    let flags = spawn(&mut host, "flags", &[]);
    let others: Vec<u32> = (0..3).map(|_| spawn(&mut host, "abi", &[])).collect();
    let before = memory::free_bytes();
    host.run(|_| false);
    assert_eq!(ended(&host, flags), (Ending::Exit(0), "flags ok\n".into()));
    for id in others {
        let (ending, out) = ended(&host, id);
        assert_eq!(
            (ending, out.as_str()),
            (Ending::Exit(0), expected_output("abi"))
        );
    }
    assert!(memory::free_bytes() >= before);
}

/// Hostile: cells that write every register the kernel does not save per
/// thread share the CPUs with cells that only read them, which find them as
/// a program starts; with and without KPTI, whose entries differ.
fn registers_a_cell_writes_do_not_reach_the_next() {
    for kpti in [false, true] {
        arch::user::set_kpti(kpti);
        let mut host = Host::new();
        let ids: Vec<(u32, &str)> = (0..12)
            // One in three, so that each of 4 CPUs gets both kinds.
            .map(|i| match i % 3 {
                0 => (spawn(&mut host, "registers", &[b"fill", b"300"]), ""),
                _ => {
                    let id = spawn(&mut host, "registers", &[b"look", b"300"]);
                    (id, "registers clean\n")
                }
            })
            .collect();
        host.run(|_| false);
        for (id, out) in ids {
            assert_eq!(
                ended(&host, id),
                (Ending::Exit(0), out.into()),
                "kpti {kpti}"
            );
        }
    }
}

/// Hostile: a copy of a template changes its thread pointer without a
/// system call, next to copies that hold the same one: each of them keeps
/// it (on x86_64 the kernel took it for loaded already, and they ran on the
/// other's).
fn a_copy_changing_its_thread_pointer_leaves_its_siblings() {
    let ways: [&[&[u8]]; 2] = [&[b"copies", b"300"], &[b"copies", b"300", b"unseen"]];
    for (kpti, way) in [false, true]
        .into_iter()
        .flat_map(|kpti| ways.map(|way| (kpti, way)))
    {
        arch::user::set_kpti(kpti);
        let mut host = Host::new();
        let template = spawn(&mut host, "registers", way);
        while host.output(template) != Some(b"ready\n") {
            host.step();
        }
        assert!(host.freeze(template));
        let copy = host
            .spawn_from_template(template, true, false)
            .expect("a copy");
        while host.output(copy) != Some(b"copy\n") {
            host.step();
        }
        // More than the CPUs, so that they share one with it.
        let siblings = host.fork(copy, 6).expect("fork");
        host.run(|_| false);
        assert_eq!(ended(&host, copy), (Ending::Exit(0), "copy\n".into()));
        for id in siblings {
            assert_eq!(
                ended(&host, id),
                (Ending::Exit(0), "pointer kept\n".into()),
                "kpti {kpti}, {} arguments",
                way.len()
            );
        }
    }
}

/// Hostile: whatever selector a cell loads in FS, the base is then as the
/// kernel wrote it or 0, and in GS 0: what lets the kernel see from the
/// selectors, and from a thread pointer of 0, that nothing is to be reset
/// (design D1 of `cheaper-register-reset`). It can load null (0 to 3) and
/// the user data and code segments; any other ends it: of the kernel, past
/// the GDT.
#[cfg(target_arch = "x86_64")]
fn a_cell_moves_no_segment() {
    let mut host = Host::new();
    let ids: Vec<u32> = (0..0x48)
        .map(|s| {
            let s = alloc::format!("{s}");
            spawn(&mut host, "registers", &[b"load", s.as_bytes()])
        })
        .collect();
    host.run(|_| false);
    for (selector, &id) in ids.iter().enumerate() {
        let (ending, out) = ended(&host, id);
        match selector {
            0..=3 | 0x28..=0x2b | 0x30..=0x33 => assert!(
                ending == Ending::Exit(0) && ["fs 0 gs 0\n", "fs 8 gs 0\n"].contains(&&*out),
                "selector {selector:#x}: {ending:?} {out}"
            ),
            _ => assert_eq!(ending, Ending::Fault, "selector {selector:#x}: {out}"),
        }
    }
}

/// Hostile: an x87 error a cell leaves pending, unmasked, while others use
/// the x87 on the same CPUs reaches neither them nor the kernel, which
/// saves and loads their state; the cell meets it at its next x87
/// instruction that waits (`CR0.NE`, change `own-cpu-state`).
#[cfg(target_arch = "x86_64")]
fn a_pending_x87_error_stays_with_its_cell() {
    let mut host = Host::new();
    let ids: Vec<u32> = (0..8)
        .map(|i| {
            let mode: &[u8] = if i % 2 == 0 { b"pending" } else { b"x87" };
            spawn(&mut host, "registers", &[mode, b"200"])
        })
        .collect();
    host.run(|_| false);
    for (i, &id) in ids.iter().enumerate() {
        let (ending, out) = ended(&host, id);
        if i % 2 == 0 {
            assert_eq!(ending, Ending::Fault, "{out}");
            assert!(out.starts_with("pending\nwaiting\n"), "{out}");
            assert!(!out.contains("lost"), "{out}");
        } else {
            assert_eq!((ending, &*out), (Ending::Exit(0), "x87 ok\n"));
        }
    }
}

/// Hostile: a register cell code could write and the kernel does not switch
/// ends the cell that writes it (the list is in the cell's `closed`).
fn registers_the_kernel_does_not_switch_trap() {
    #[cfg(target_arch = "x86_64")]
    let count = if arch::user::has_umip() { 13 } else { 8 };
    #[cfg(target_arch = "aarch64")]
    let count = 11;
    let mut host = Host::new();
    let ids: Vec<u32> = (0..count)
        .map(|k| {
            let k = alloc::format!("{k}");
            spawn(&mut host, "registers", &[b"closed", k.as_bytes()])
        })
        .collect();
    host.run(|_| false);
    let open: Vec<usize> = (0..count)
        .filter(|&k| ended(&host, ids[k]).0 != Ending::Fault)
        .collect();
    assert!(open.is_empty(), "registers {open:?} are open to a cell");
}

/// Hostile: cells ask for memory where the local descriptor table a CPU
/// starts with is, which is refused, and load a segment of that table in FS
/// or in GS: each ends, on every CPU.
#[cfg(target_arch = "x86_64")]
fn a_cell_has_no_descriptor_table() {
    let mut host = Host::new();
    let (mut seen, mut rounds) = (0, 0);
    while seen != u32::MAX >> (32 - crate::smp::count()) {
        rounds += 1;
        assert!(rounds <= 100, "only CPUs {seen:#b} ran such a cell");
        let ids: Vec<u32> = (0..4 * crate::smp::count())
            .map(|i| {
                let register: &[u8] = if i % 2 == 0 { b"fs" } else { b"gs" };
                spawn(&mut host, "registers", &[b"table", register])
            })
            .collect();
        host.run(|_| false);
        for id in ids {
            let (ending, out) = ended(&host, id);
            assert_eq!(ending, Ending::Fault, "a cell loaded its own: {out}");
            seen |= host.finished(id).expect("ended").cpus;
        }
    }
}

/// [`a_cell_has_no_descriptor_table`] on CPUs without SMAP and SMEP, as the
/// `ktest-no-smap` step's are: SMAP alone would end those cells too.
#[cfg(target_arch = "x86_64")]
pub(super) fn a_cell_has_no_descriptor_table_without_smap() {
    assert_eq!(arch::user::user_guards_on(), 0, "this CPU has SMAP or SMEP");
    a_cell_has_no_descriptor_table();
}

/// Finding S14 (spec `isolation`): a cell maps one page of a published
/// library 70000 times, more references to the page cache's frame than 16
/// bits count. The kernel keeps running (it panicked), every mapping reads
/// the file, a cell next to it finishes, and every frame comes back.
fn one_page_mapped_without_end_cannot_stop_the_kernel() {
    let before = memory_balance();
    let mut host = Host::new();
    let (sharer, pages) = with_public_page(&mut host, "sharer", &[b"sharer"], b"/shared");
    let other = spawn(&mut host, "hello", &[]);
    host.run(|_| false);
    assert_eq!(
        ended(&host, sharer),
        (Ending::Exit(0), "shares ok\n".into())
    );
    assert_eq!(ended(&host, other).0, Ending::Exit(0));
    drop(host);
    crate::cell::withdraw_pages(&pages);
    drop(pages);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// The CPU's random-number instruction, where it has one, gives bytes that
/// differ from one read to the next (QEMU's `max` CPU has it on both
/// architectures; without it the boot says `getrandom` is predictable).
fn hardware_entropy_works_where_present() {
    use rhizo_hal::Entropy;
    let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
    if !arch::random::HardwareEntropy.fill(&mut a) {
        arch::console::BootConsole.write_bytes(b"(no hardware random source on this CPU) ");
        return;
    }
    assert!(arch::random::HardwareEntropy.fill(&mut b));
    assert_ne!(a, b, "two reads gave the same bytes");
    assert_ne!(a, [0; 32]);
}

/// `getrandom` is a private stream per cell (spec `isolation`): independent
/// cells, forks, copies of a template and two resumes of one snapshot all
/// draw different bytes after the point they share.
fn no_two_cells_draw_the_same_random_bytes() {
    fn ready(host: &mut Host) -> u32 {
        let id = spawn(host, "dice", &[]);
        while host.output(id) != Some(b"ready\n") {
            host.step();
        }
        id
    }
    let mut host = Host::new();
    // Each is used as soon as it is ready (stepping may end the others).
    let mut ids = alloc::vec![ready(&mut host)];
    ids.extend(host.fork(ids[0], 2).expect("fork"));
    ids.push(ready(&mut host));
    let template = ready(&mut host);
    assert!(host.freeze(template));
    for _ in 0..2 {
        ids.push(
            host.spawn_from_template(template, true, false)
                .expect("copy"),
        );
    }
    let suspended = ready(&mut host);
    let bytes = host
        .suspend(suspended)
        .expect("suspend")
        .export(&DirectMap, crate::arch::mem::crc32c);
    for mode in [Resume::Eager, Resume::Lazy] {
        let snapshot =
            Snapshot::from_bytes(bytes.clone(), arch::user::MACHINE, crate::arch::mem::crc32c)
                .expect("valid");
        ids.push(host.resume(snapshot, mode, true, false).expect("resume"));
    }
    host.run(|_| false);
    let mut draws: Vec<alloc::string::String> = ids
        .iter()
        .map(|&id| {
            let (ending, out) = ended(&host, id);
            assert_eq!(ending, Ending::Exit(0), "{out}");
            out.trim_start_matches("ready\n").trim_end().into()
        })
        .collect();
    assert!(draws.iter().all(|d| d.len() == 32), "{draws:?}");
    draws.sort();
    draws.dedup();
    assert_eq!(draws.len(), ids.len(), "two cells drew the same bytes");
}
