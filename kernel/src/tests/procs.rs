//! Processes of a crew (change `add-cell-processes`).

use super::cells::ended_as_expected;
use super::*;
use crate::cell::{drag_work_for, no_files, now_ns};
use rhizo_cell::quota::Quota;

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
    ktest_case!(a_crew_has_its_leads_console),
    ktest_case!(a_crew_has_one_network),
    ktest_case!(a_resumed_lead_makes_processes),
    ktest_case!(a_crew_numbers_its_processes),
    ktest_case!(a_crew_shares_its_grants),
    ktest_case!(fork_is_not_interrupted),
    ktest_case!(a_fork_is_the_askers_cpu_time, 20),
    ktest_case!(a_crew_holds_its_limit),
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
/// bytes, and whose standard input the host writes.
fn lead(host: &mut Host, args: &[&[u8]], memory: u64, cells: u32) -> u32 {
    lead_below(host, rhizo_cap::HOST, args, memory, cells)
}

/// Such a program below cell `parent`.
fn lead_below(host: &mut Host, parent: u32, args: &[&[u8]], memory: u64, cells: u32) -> u32 {
    let mut files = no_files();
    files.host_input().expect("standard input");
    let mut argv = alloc::vec![&b"crew"[..]];
    argv.extend_from_slice(args);
    let image = crate::cell::test_image("crew");
    let id = host.spawn_with_files(image, &argv, files, true, false);
    let id = id.expect("spawn crew");
    let spec = rhizo_cap::Spec {
        limits: rhizo_cap::Limits {
            memory,
            cpu_ns: u64::MAX,
            sockets: 6,
            cells,
        },
        procs: true,
        ..Default::default()
    };
    host.place(id, parent, spec, 0).expect("placed");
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
    lead_says(&[b"shares"], 16 << 20, 4, "made=2 is=1 of=0 shared\n");
}

/// A process that waits for what another does to a pipe goes on once it did:
/// room to write, bytes to read, and the end of the last to write.
fn a_crew_waits_for_its_processes() {
    lead_says(&[b"turns"], 16 << 20, 4, "all of it\n");
}

/// Past its processes, `EAGAIN`, those that ended among them until they are
/// waited for.
fn a_crew_has_only_so_many() {
    lead_says(&[b"again"], 16 << 20, 3, "made=3 then=-11 \n");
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

/// What any process prints is in the lead's output, in the order written, and
/// the input goes to the one that reads it.
fn a_crew_has_its_leads_console() {
    lead_says(&[b"prints"], 16 << 20, 4, "one two three four five\n");
    let mut host = Host::new();
    let id = lead(&mut host, &[b"reads"], 16 << 20, 4);
    handles::until_printed(&mut host, id, "ready\n");
    assert_eq!(host.input(id, Some(b"hello\n")), Some(Ok(())));
    host.run(|_| false);
    let done = host.finished(id).expect("ended");
    let said = alloc::string::String::from_utf8_lossy(&done.output);
    assert_eq!(said, "ready\nhello\nafter it\n");
}

/// Runs `host` until lead `id` printed `says` and has no process left.
fn alone_after(host: &mut Host, id: u32, says: &str) {
    handles::until_printed(host, id, says);
    host.run(|h| h.tree().get(id).is_some_and(|n| n.children() == 0));
}

/// Suspended once its processes ended, a lead has the numbers it gave and
/// makes others when it is back, its pages restored at once or later. Copies
/// of it are refused.
fn a_resumed_lead_makes_processes() {
    for mode in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        let id = lead(&mut host, &[b"later"], 16 << 20, 4);
        alone_after(&mut host, id, "made=2 ready\n");
        assert_eq!(host.fork(id, 1), None);
        assert!(!host.freeze(id));
        let snapshot = host.suspend(id).expect("alone");
        let back = host.resume(snapshot, mode, true, false).expect("resumed");
        assert_eq!(host.input(back, Some(b"go\n")), Some(Ok(())));
        alone_after(&mut host, back, "made=3 ready again\n");
        assert_eq!(host.input(back, Some(b"go\n")), Some(Ok(())));
        host.run(|_| false);
        let done = host.finished(back).expect("ended");
        let said = alloc::string::String::from_utf8_lossy(&done.output);
        assert_eq!(said, "made=3 ready again\nis=1 \n");
    }
}

/// A process accepts, on a socket it inherited, what its parent connects over
/// the loopback of the crew.
fn a_crew_has_one_network() {
    lead_says(&[b"talks"], 16 << 20, 4, "one network\n");
}

/// The numbers of a crew are its own: a lead that is not the first cell of its
/// domain is 1 too, and what it makes from 2 up.
fn a_crew_numbers_its_processes() {
    const SAYS: &str = "is=1 of=0 is=2 of=1 is=3 of=1 \n";
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 32 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 8));
    let id = lead_below(&mut host, root, &[b"numbers"], 16 << 20, 4);
    handles::until_printed(&mut host, id, SAYS);
    assert_eq!(host.tree().get(id).map(|n| n.children()), Some(2));
    handles::go(&mut host, id);
    handles::until_printed(&mut host, id, &[SAYS, SAYS].concat());
    handles::go(&mut host, id);
    host.run(|h| h.finished(id).is_some());
    let done = host.finished(id).expect("ended");
    assert_eq!(done.ending, Ending::Exit(0));
}

/// Its processes send on a channel they inherited and connect to a cell that
/// their lead was given a handle on; once the host revokes both, none does.
fn a_crew_shares_its_grants() {
    use rhizo_cap::{Actor, Rights};
    let mut host = Host::new();
    let peer = spawn(&mut host, "crew", &[b"hears"]);
    let other = spawn(&mut host, "idle", &[]);
    let id = lead(&mut host, &[b"grants"], 16 << 20, 4);
    let all = Rights::SEND | Rights::RECEIVE;
    let ends = host
        .grant_channel(id, peer, all, b"all")
        .expect("a channel");
    let handle = host.grant(Actor::Host, id, other, Rights::MESSAGE, b"all");
    let handle = handle.expect("a handle");
    let given = host.grant_list().len();
    let each = "sent=1 connected=0 ";
    let first = [each, each, each, "\n"].concat();
    handles::until_printed(&mut host, id, &first);
    assert!(host.grant_list().len() >= given, "still there");
    host.revoke(Actor::Host, ends[0]).expect("revoked");
    host.revoke(Actor::Host, handle).expect("revoked");
    handles::go(&mut host, id);
    host.run(|h| {
        h.output(id)
            .is_some_and(|o| o.len() > first.len() && o.ends_with(b"\n"))
    });
    let said = host.output(id).expect("live");
    let said = alloc::string::String::from_utf8_lossy(&said[first.len()..]).into_owned();
    let each = said.split_at(said.len() / 3).0;
    assert_eq!(
        said,
        [each, each, each, "\n"].concat(),
        "the same error in each"
    );
    assert!(
        each.starts_with("sent=-") && each.ends_with("connected=-13 "),
        "{said}"
    );
    host.run(|h| h.finished(peer).is_some());
    let heard = &host.finished(peer).expect("ended").output;
    assert_eq!(heard, b"123 all\n");
}

/// A signal with a handler that comes while a process is made does not end the
/// call (spec `linux-abi`, "A signal during a fork").
fn fork_is_not_interrupted() {
    lead_says(&[b"signaled"], 16 << 20, 30, "made all\n");
}

/// Making a process, or refusing one, is the CPU time of the cell that asked,
/// and past its cap it waits until that is paid (spec `cell-hierarchy`,
/// "Requests count as the asker's CPU time").
fn a_fork_is_the_askers_cpu_time() {
    const MUCH: u64 = 1_000_000_000;
    for (cells, says) in [
        (4, "made=3 ready again\nis=1 \n"),
        (1, "made=-11 ready again\nis=1 \n"),
    ] {
        let mut host = Host::new();
        let above = spawn(&mut host, "idle", &[]);
        let capped = rhizo_cap::Spec {
            limits: rhizo_cap::Limits {
                memory: 24 << 20,
                cpu_ns: u64::MAX,
                sockets: 8,
                cells: 8,
            },
            cpu_max: 250,
            ..Default::default()
        };
        host.place(above, rhizo_cap::HOST, capped, 0)
            .expect("placed");
        let id = lead_below(&mut host, above, &[b"later"], 16 << 20, cells);
        let other = spawn(&mut host, "idle", &[]);
        let counted = Quota {
            cpu_ns: 1 << 40,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(other, counted, 0));
        let counted = Quota {
            memory: 16 << 20,
            sockets: 6,
            ..counted
        };
        assert!(host.set_limits(id, counted, cells));
        alone_after(&mut host, id, "made=2 ready\n");
        assert!(host.take_output(id).is_some());
        host.run(|h| h.asleep(other));
        let used = |h: &mut Host| [id, other].map(|c| h.cpu_ns(c).expect("live"));
        let before = used(&mut host);
        drag_work_for(id, MUCH);
        assert_eq!(host.input(id, Some(b"go\n")), Some(Ok(())));
        host.run(|h| h.cpu_ns(id) >= Some(before[0] + MUCH));
        drag_work_for(0, 0);
        assert!(host.cap_holds(id), "over its cap");
        // It has its answer, and on another CPU may have gone on with it
        // while the work was not over: what it is told now waits.
        let from = now_ns();
        assert_eq!(host.input(id, Some(b"go\n")), Some(Ok(())));
        host.run(|h| h.finished(id).is_some());
        // Of each 100 ms, 25 are paid.
        assert!(now_ns() - from > 2 * MUCH, "it waited");
        let done = host.finished(id).expect("ended");
        let said = alloc::string::String::from_utf8_lossy(&done.output);
        assert_eq!(said, says);
        let paid = host.cpu_ns(other).expect("live");
        assert_eq!(paid, before[1], "nobody else pays");
        assert!(host.kill(above) && host.kill(other));
    }
}

/// What the processes of a crew write of the pages they share, their files
/// and their sockets stay within the limits of their lead, whichever asks.
fn a_crew_holds_its_limit() {
    const MEMORY: u64 = 10 << 20;
    let mut host = Host::new();
    let id = lead(&mut host, &[b"fills"], MEMORY, 4);
    let mut most = 0;
    host.run(|h| {
        most = most.max(h.charged_frames(id).unwrap_or(0));
        false
    });
    assert!(most * 4096 <= MEMORY, "{most} frames");
    let done = host.finished(id).expect("ended");
    // Told of the process that was refused a page, and then to the end.
    let said = alloc::string::String::from_utf8_lossy(&done.output);
    let last = said.lines().last();
    assert_eq!(last, Some("sockets=6 "), "{said}");
    assert_eq!(done.ending, Ending::Exit(0));
}
