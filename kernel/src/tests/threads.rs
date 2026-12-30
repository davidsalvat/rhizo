//! Threads (H14).

use super::*;
use crate::cell::now_ns;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(threads_behave_as_on_linux_and_return_memory),
    ktest_case!(spinning_thread_does_not_starve_its_siblings),
    ktest_case!(spinning_threads_do_not_keep_a_wake_up_from_a_sibling),
    ktest_case!(thread_count_does_not_buy_cpu_time),
    ktest_case!(a_thread_table_past_the_kernels_memory_is_refused),
    ktest_case!(cells_whose_threads_all_wait_use_no_cpu, 293),
    ktest_case!(threaded_cell_survives_suspend_and_resume, 95),
    ktest_case!(forks_of_a_threaded_cell_run_all_threads),
    ktest_case!(template_of_a_threaded_program),
    ktest_case!(a_threaded_pause_is_seen_next_to_busy_cells),
    ktest_case!(threads_that_end_take_no_memory_in_a_fork),
    ktest_case!(threads_that_end_read_no_zeros_of_a_template),
];

/// Raw `clone` and futexes (`threads`) and glibc's pthreads, mutexes and
/// condition variables (`libc_threads`) behave as on Linux, and a threaded
/// cell returns every frame: thread stacks, arenas, all of it.
fn threads_behave_as_on_linux_and_return_memory() {
    assert_no_leak("threads");
    assert_no_leak("libc_threads");
}

/// A thread prints and calls `exit_group` while the first spins: the cell
/// ends with every thread, and all its memory comes back.
fn spinning_thread_does_not_starve_its_siblings() {
    fn round() {
        let mut host = Host::new();
        let id = spawn(&mut host, "threads", &[b"starve"]);
        host.run(|h| h.finished(id).is_some());
        assert_eq!(ended(&host, id), (Ending::Exit(0), "not starved\n".into()));
        assert_eq!(host.live(), 0);
    }
    round();
    let before = free_or_in_heap();
    round();
    assert_eq!(free_or_in_heap(), before, "every frame returned");
}

/// A byte arrives for a thread waiting on a socket while two threads of
/// its cell spin, on CPUs of their own if there are enough: some CPU always
/// runs the cell, and the thread runs all the same.
fn spinning_threads_do_not_keep_a_wake_up_from_a_sibling() {
    let mut host = Host::new();
    host.wait_unwatched();
    let id = spawn(&mut host, "threads", &[b"wake"]);
    host.run_until(now_ns() + 3_000_000_000, |h| h.finished(id).is_some());
    let ending = host.finished(id).map(|f| f.ending);
    assert_eq!(ending, Some(Ending::Exit(0)), "the waiting thread ran");
}

/// Scheduling steps until a `chatter` cell ends next to a cell of `n`
/// spinning threads.
fn steps_next_to_spinners(n: &[u8]) -> usize {
    let mut host = Host::new();
    let spinner = spawn(&mut host, "threads", &[b"spin", n]);
    let chatter = spawn(&mut host, "chatter", &[]);
    let mut steps = 0;
    while host.finished(chatter).is_none() {
        host.step();
        steps += 1;
    }
    assert!(host.kill(spinner));
    steps
}

/// Threads of one cell until its table cannot grow: the kernel refuses the
/// next one, and goes on, instead of ending on a failed allocation.
fn a_thread_table_past_the_kernels_memory_is_refused() {
    use rhizo_cell::threads::{Thread, Threads};
    let regs = rhizo_cell::Registers::default();
    let mut threads = Threads::new(Thread::new(1, regs));
    while threads.spawn(regs, 0).is_some() {}
    let held = threads.len();
    assert!(held > 1000, "{held} threads");
    assert_eq!(threads.spawn(regs, 0), None);
    assert_eq!(threads.len(), held, "a refused thread changes nothing");
}

fn thread_count_does_not_buy_cpu_time() {
    let one = steps_next_to_spinners(b"1");
    let four = steps_next_to_spinners(b"4");
    assert_eq!(four, one, "the cell, not the thread, gets the time");
}

fn cells_whose_threads_all_wait_use_no_cpu() {
    let mut host = Host::new();
    let parked = spawn(&mut host, "threads", &[b"park"]);
    let hello = spawn(&mut host, "hello", &[]);
    host.run(|_| false); // returns: only a cell that can never run is left
    assert_eq!(
        ended(&host, hello),
        (Ending::Exit(0), "hello from a cell\n".into())
    );
    assert_eq!(host.live(), 1, "the waiting cell is still live");
    assert!(host.finished(parked).is_none());
    // Its threads still wait after a suspend and resume, and it can be killed.
    let snapshot = host.suspend(parked).expect("live");
    let parked = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    host.run(|_| false);
    assert!(host.kill(parked));
    assert_eq!(ended(&host, parked).0, Ending::Killed);
}

pub(super) fn expected_output(name: &str) -> &'static str {
    expected::PROGRAMS
        .iter()
        .find(|p| p.0 == name)
        .unwrap_or_else(|| panic!("{name} is not in cells/expected.rs"))
        .1
}

/// `libc_threads` suspended after every scheduling step and resumed from
/// the snapshot's bytes (threads waiting on condition variables included),
/// eagerly and lazily: its output is the uninterrupted one.
fn threaded_cell_survives_suspend_and_resume() {
    for mode in [Resume::Eager, Resume::Lazy] {
        // Progress for the harness: the run prints nothing else meanwhile.
        arch::console::BootConsole.write_bytes(if mode == Resume::Eager {
            b"(eager) "
        } else {
            b"(lazy) "
        });
        let mut host = Host::new();
        let mut id = spawn(&mut host, "libc_threads", &[]);
        let mut output = Vec::new();
        let mut resumes = 0;
        loop {
            host.step();
            if let Some(done) = host.finished(id) {
                assert_eq!(done.ending, Ending::Exit(0));
                output.extend_from_slice(&done.output);
                break;
            }
            let snapshot = host.suspend(id).expect("live");
            output.extend_from_slice(&host.finished(id).expect("suspended").output);
            let snapshot = Snapshot::from_bytes(
                snapshot.export(&DirectMap, crate::arch::mem::crc32c),
                crate::arch::user::MACHINE,
                crate::arch::mem::crc32c,
            )
            .expect("valid");
            id = host.resume(snapshot, mode, true, false).expect("resume");
            resumes += 1;
            // A slow run is no hang: a dot every 8 resumes (about a second
            // on AArch64 under QEMU) keeps the harness's silence limit away.
            if resumes % 8 == 0 {
                arch::console::BootConsole.write_bytes(b".");
            }
        }
        assert!(resumes >= 20, "suspended {resumes} times");
        assert_eq!(
            alloc::string::String::from_utf8_lossy(&output),
            expected_output("libc_threads")
        );
    }
}

/// Spawns `libc_threads` and runs it until its workers wait for the go.
fn threaded_ready(host: &mut Host) -> u32 {
    let id = spawn(host, "libc_threads", &[]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    id
}

fn forks_of_a_threaded_cell_run_all_threads() {
    let after_ready = expected_output("libc_threads")
        .strip_prefix("ready\n")
        .expect("ready first");
    let mut host = Host::new();
    let parent = threaded_ready(&mut host);
    let children = host.fork(parent, 2).expect("fork");
    host.run(|_| false);
    assert_eq!(
        ended(&host, parent),
        (Ending::Exit(0), expected_output("libc_threads").into())
    );
    for child in children {
        assert_eq!(ended(&host, child), (Ending::Exit(0), after_ready.into()));
    }
}

fn template_of_a_threaded_program() {
    let after_ready = expected_output("libc_threads")
        .strip_prefix("ready\n")
        .expect("ready first");
    let mut host = Host::new();
    let template = threaded_ready(&mut host);
    assert!(host.freeze(template));
    let ids: Vec<u32> = (0..3)
        .map(|_| {
            host.spawn_from_template(template, true, true)
                .expect("spawn")
        })
        .collect();
    host.run(|_| false);
    for id in ids {
        assert_eq!(ended(&host, id), (Ending::Exit(0), after_ready.into()));
    }
}

/// A threaded template pauses after its line while three other cells use
/// every slice they get (change `fix-node-pause`): the thread it wakes at
/// the line yields four times before it waits, and the host still sees
/// every thread wait before the 20 ms sleep after the line ends. A copy
/// of the template starts at that pause.
fn a_threaded_pause_is_seen_next_to_busy_cells() {
    let mut host = Host::new();
    let busy: Vec<u32> = (0..3).map(|_| spawn(&mut host, "spin", &[])).collect();
    let template = spawn(&mut host, "threads", &[b"pause"]);
    host.run_to_pause(template, b"ready", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(template));
    let copy = host
        .spawn_from_template(template, true, false)
        .expect("copy");
    for id in busy {
        assert!(host.kill(id));
    }
    host.run(|h| h.finished(copy).is_some());
    assert_eq!(ended(&host, copy), (Ending::Exit(0), "done\n".into()));
}

/// Threads that start and end on a stack mapped before the fork take none of
/// it for the fork (spec `linux-abi`, "Memory a cell no longer needs"): as
/// each ends, glibc gives `MADV_DONTNEED` for nearly all of its 8 MiB.
fn threads_that_end_take_no_memory_in_a_fork() {
    let free = || memory::with_frames(|f| f.free_frames()).expect("frames");
    let mut host = Host::new();
    let id = thread_ends(&mut host);
    let copy = host.fork(id, 1).expect("fork")[0];
    let (was, mut least) = (free(), usize::MAX);
    assert_eq!(host.input(copy, Some(b"x")), Some(Ok(())));
    host.run(|h| {
        least = least.min(free());
        h.finished(copy).is_some()
    });
    assert_eq!(ended(&host, copy), (Ending::Exit(0), "3 threads\n".into()));
    let took = was.saturating_sub(least);
    assert!(took < 512, "the fork took {took} frames");
    assert!(host.kill(id));
}

/// A `thread_ends` that ran one thread and waits to be told to run three.
fn thread_ends(host: &mut Host) -> u32 {
    let mut files = rhizo_fs::Fs::new();
    files.host_input().expect("standard input");
    let image = crate::cell::test_image("thread_ends");
    let argv: &[&[u8]] = &[b"thread_ends", b"3"];
    let id = host.spawn_with_files(image, argv, files, true, false);
    let id = id.expect("spawn");
    host.run(|h| h.output(id) == Some(b"ready\n") && h.waits(id));
    id
}

/// Threads that end in a copy of a template do not read the memory of their
/// stacks known to be zero (spec `linux-abi`, "Memory a cell no longer
/// needs"): also in a copy of a copy, frozen in its turn, of a template
/// loaded from a snapshot, and with another template dropped half marked.
fn threads_that_end_read_no_zeros_of_a_template() {
    fn round() {
        let mut host = Host::new();
        let first = thread_ends(&mut host);
        let copied = host.fork(first, 1).expect("fork")[0];
        // A host never idle that makes and drops templates keeps none.
        let dropped = host.fork(first, 3).expect("fork");
        assert!(dropped.iter().all(|&id| host.freeze(id)));
        assert!(dropped.iter().all(|&id| host.drop_template(id)));
        assert!(host.zeros_marked(), "no step was run, and none waits");
        let gone = host.fork(first, 1).expect("fork")[0];
        assert!(host.freeze(gone) && host.freeze(first) && host.freeze(copied));
        host.step(); // one step of the first of them
        assert!(!host.zeros_marked() || !marks());
        assert!(host.drop_template(gone));
        host.step(); // one step of `first`
        assert!(!host.zeros_marked() || !marks());
        assert!(host.suspend(first).is_none(), "a template stays one");
        let snapshot = host.template_snapshot(first).expect("memory");
        host.run(|h| h.zeros_marked());
        assert!(host.zeros_marked(), "the run ends once they are");
        let loaded = host.load_template(snapshot).expect("memory");
        let again = host.spawn_from_template(first, true, false).expect("copy");
        assert!(host.freeze(again));
        host.run(|h| h.zeros_marked());
        for template in [first, copied, again, loaded] {
            let copy = host.spawn_from_template(template, true, false);
            let copy = copy.expect("copy");
            assert_eq!(host.input(copy, Some(b"x")), Some(Ok(())));
            crate::prof::start();
            host.run(|h| h.finished(copy).is_some());
            let read = crate::prof::stop().count(crate::prof::Count::ZeroLooks);
            let (ending, out) = ended(&host, copy);
            assert_eq!(ending, Ending::Exit(0));
            assert!(out.ends_with("3 threads\n"), "{out}");
            // Of three times 8 MiB, the last 2 MiB of each: a page the
            // thread writes to.
            assert!(!marks() || read < 3 * 600, "{read} frames read");
            assert!(host.drop_template(template));
        }
    }
    round();
    let before = free_or_in_heap();
    round();
    assert_eq!(free_or_in_heap(), before, "every frame returned");
}

/// Whether this architecture has a bit to mark zero pages with.
fn marks() -> bool {
    use rhizo_mm::paging::EntryFormat;
    crate::arch::platform::Format::ZERO != 0
}
