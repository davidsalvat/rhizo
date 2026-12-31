//! Processes of a crew (change `add-cell-processes`).

use super::cells::ended_as_expected;
use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[ktest_case!(a_crew_of_one_runs_as_a_cell)];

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
    handles::until_printed(&mut host, back, "done\n");
    let snapshot = host.suspend(back).expect("suspended");
    snapshots::keeper_end(&mut host, snapshot, Resume::Lazy);
}
