//! Processes of a crew (change `add-cell-processes`).

use super::cells::ended_as_expected;
use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_crew_of_one_runs_as_a_cell),
    ktest_case!(fork_without_procs_is_enosys),
    ktest_case!(fork_copies_one_thread),
    ktest_case!(half_a_crew_is_not_taken),
    ktest_case!(a_crew_shares_files_and_offsets),
    ktest_case!(a_crew_waits_for_its_processes),
    ktest_case!(a_crew_has_only_so_many),
    ktest_case!(a_crew_forks_within_its_memory),
];

/// Those that open files, wait for descriptors or take signals.
const PROGRAMS: &[&str] = &[
    "filer",
    "libc_files",
    "links",
    "locks",
    "writes",
    "devices",
    "piper",
    "loopback",
    "libc_net",
    "waits",
    "threads",
    "libc_threads",
    "signals",
    "exec",
    "namer",
    "hostile_ptrs",
    "fuzz",
];

/// Programs whose files are a crew's, behind its lock, do all they do as cells:
/// on files, pipes, sockets and `epoll`, with several threads and with
/// signals. Their files are a cell's again once they are suspended.
fn a_crew_of_one_runs_as_a_cell() {
    for name in PROGRAMS {
        let mut host = Host::new();
        let id = spawn(&mut host, name, &[]);
        assert!(host.start_crew_files(id), "{name}");
        host.run(|_| false);
        let done = host.finished(id).expect("ended");
        ended_as_expected(name, done.ending, done.output.clone());
    }
    let mut host = Host::new();
    let lead = spawn(&mut host, "keeper", &[b"mprotect", b"await"]);
    assert!(host.start_crew_files(lead));
    // It waits there, not before.
    host.run(|h| h.output(lead).is_some_and(|o| o.ends_with(b"done\n")));
    assert!(host.write_file(lead, b"/made", b"by a process"));
    let snapshot = host.suspend(lead).expect("suspended");
    let made = snapshot.files().stat(None, b"/made").expect("there");
    assert_eq!(made.size, 12);
    let back = host.resume(snapshot, Resume::Eager, true, true);
    let back = back.expect("resumed");
    host.step();
    let snapshot = host.suspend(back).expect("suspended");
    snapshots::keeper_end(&mut host, snapshot, Resume::Lazy);
}

/// Program `crew` with `args`, which may have `cells` processes in `memory`
/// bytes.
fn lead(host: &mut Host, args: &[&[u8]], memory: u64, cells: u32) -> u32 {
    let id = spawn(host, "crew", args);
    let spec = rhizo_cap::Spec {
        limits: rhizo_cap::Limits {
            memory,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells,
        },
        procs: true,
        ..Default::default()
    };
    host.place(id, rhizo_cap::HOST, spec, 0).expect("placed");
    id
}

/// Runs such a lead until every cell ended, and again: what it says is `says`
/// each time, and the second leaves no frame behind.
fn lead_says(args: &[&[u8]], memory: u64, cells: u32, says: &str) {
    let run = || {
        let mut host = Host::new();
        let id = lead(&mut host, args, memory, cells);
        host.run(|_| false);
        let done = host.finished(id).expect("ended");
        assert_eq!(alloc::string::String::from_utf8_lossy(&done.output), says);
        assert_eq!(done.ending, Ending::Exit(0), "{args:?}");
    };
    run();
    let before = memory_balance().0;
    run();
    assert_eq!(memory_balance().0, before, "{args:?}: every frame is back");
}

fn fork_without_procs_is_enosys() {
    let mut host = Host::new();
    let id = spawn(&mut host, "crew", &[]);
    host.run(|_| false);
    let done = host.finished(id).expect("ended");
    assert_eq!(
        alloc::string::String::from_utf8_lossy(&done.output),
        "fork=-38 \n"
    );
}

/// What takes a cell with its files whole takes neither a lead with another
/// process nor that one, and both go on. The end of either is one of a crew.
fn half_a_crew_is_not_taken() {
    let mut host = Host::new();
    let beats = |h: &mut Host, id| h.output(id).map_or(0, |o| o.len());
    for lead_ends in [false, true] {
        let id = lead(&mut host, &[b"beats"], 16 << 20, 4);
        host.run(|h| beats(h, id) > 0);
        let crew = host.tree().subtree(id).expect("live");
        let &[_, other] = &crew[..] else {
            panic!("two processes, not {crew:?}");
        };
        for cell in [id, other] {
            assert!(host.suspend(cell).is_none(), "suspended {cell} of {crew:?}");
            assert_eq!(host.fork(cell, 1), None, "copied {cell} of {crew:?}");
            assert!(!host.freeze(cell), "{cell} of {crew:?} is a template");
            assert!(!host.park(cell), "parked {cell} of {crew:?}");
        }
        let before = beats(&mut host, id);
        host.run(|h| beats(h, id) > before + 2);
        assert!(host.kill(if lead_ends { id } else { other }));
        host.run(|_| false);
        let done = host.finished(id).expect("ended");
        assert_eq!(done.output.ends_with(b".alone"), !lead_ends);
        assert!(host.tree().get(other).is_none());
    }
}

/// Of the threads of the process that asks, the new one has the one that did.
fn fork_copies_one_thread() {
    lead_says(&[b"thread"], 16 << 20, 4, "one there, two here\n");
}

/// Two processes move one offset and use one pipe, and neither sees what the
/// other writes in its memory.
fn a_crew_shares_files_and_offsets() {
    lead_says(&[b"shares"], 16 << 20, 4, "made=2 is=1 shared\n");
}

/// A process that waits for what another does to a pipe goes on once it did:
/// room to write, bytes to read, and the end of the last to write.
fn a_crew_waits_for_its_processes() {
    lead_says(&[b"turns"], 16 << 20, 4, "all of it\n");
}

/// Past its processes, `EAGAIN`.
fn a_crew_has_only_so_many() {
    lead_says(&[b"many"], 16 << 20, 3, "made=3 then=-11 \n");
}

/// Past its memory, `ENOMEM`, with every process it made as it was.
fn a_crew_forks_within_its_memory() {
    let mut host = Host::new();
    let id = lead(&mut host, &[b"many"], 1 << 20, 1000);
    host.run(|_| false);
    let done = host.finished(id).expect("ended");
    let said = alloc::string::String::from_utf8_lossy(&done.output);
    assert!(said.ends_with(" then=-12 \n"), "{said}");
    assert!(!said.starts_with("made=0 "), "{said}");
    assert_eq!(done.ending, Ending::Exit(0));
}
