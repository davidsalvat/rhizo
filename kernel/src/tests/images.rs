//! Executables kept loaded (change `add-image-cache`).

use super::*;
use rhizo_cap::{Limits, Spec};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(an_image_spawned_again_starts_fresh),
    ktest_case!(kept_images_give_way_to_cells),
    ktest_case!(what_another_cpu_drops_is_enough),
    ktest_case!(a_mapped_image_stays_public_short_of_memory),
    ktest_case!(a_mapped_image_stays_public_as_others_load),
    ktest_case!(a_cell_from_a_kept_image_suspends_resumes_and_forks, 167),
];

/// An executable spawned again, from the space kept for it, starts with the
/// data in the executable, not what an earlier cell of it wrote; two cells
/// of it at once keep their writes to themselves.
fn an_image_spawned_again_starts_fresh() {
    let mut host = Host::new();
    let first = spawn(&mut host, "same_addr", &[b"first"]);
    host.run(|_| false);
    assert_eq!(
        ended(&host, first),
        (Ending::Exit(0), "own value ok\n".into())
    );
    let ids = [b"a", b"b"].map(|tag| spawn(&mut host, "same_addr", &[tag]));
    host.run(|_| false);
    for id in ids {
        assert_eq!(ended(&host, id), (Ending::Exit(0), "own value ok\n".into()));
    }
}

/// What `f` returns with every free frame cells may take taken meanwhile.
fn without_free_frames<T>(f: impl FnOnce() -> T) -> T {
    crate::heap::trim();
    // The frames taken are listed in themselves: the heap stays as it is.
    let mut taken = u64::MAX;
    while let Some(frame) = memory::alloc_for_cell(1) {
        DirectMap.write_u64(frame, taken);
        taken = frame;
    }
    let result = f();
    while taken != u64::MAX {
        let next = DirectMap.read_u64(taken);
        memory::with_frames(|f| f.free_contiguous(taken, 1));
        taken = next;
    }
    result
}

/// Two `libc_hello` cells, the first a root with room for the second,
/// which moves into its domain, after `then`, with no frame free for a
/// copy of the pages they share.
fn moves_without_a_copy(then: impl FnOnce(&mut Host)) {
    const MIB: u64 = 1 << 20;
    let mut host = Host::new();
    let [top, moved] = [(); 2].map(|()| spawn(&mut host, "libc_hello", &[b"libc_hello"]));
    let quota = Quota {
        memory: 16 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(top, quota, 1));
    let spec = Spec {
        limits: Limits {
            memory: 4 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        ..Spec::default()
    };
    then(&mut host);
    let placed = without_free_frames(|| host.place(moved, top, spec, 0));
    placed.expect("nothing to copy");
    assert!(host.kill(moved));
    assert!(host.kill(top));
    // Kept while they lived, it goes now that no cell maps it.
    crate::cell::drop_images();
    assert_eq!(crate::cell::kept_images(), []);
}

/// Short of frames, an executable that cells map stays kept: its pages
/// are still public, so a cell of it goes into another domain without a
/// copy of them.
fn a_mapped_image_stays_public_short_of_memory() {
    // What an allocation that fails does.
    moves_without_a_copy(|_| {
        crate::cell::drop_images();
    });
}

/// Later executables take the places of those no cell maps.
fn a_mapped_image_stays_public_as_others_load() {
    moves_without_a_copy(|host| {
        for name in ["hello", "exit3", "same_addr", "spin", "idle"] {
            let id = spawn(host, name, &[name.as_bytes()]);
            assert!(host.kill(id));
        }
    });
}

/// Short of frames, the executables kept loaded are dropped before a cell
/// is refused: with every frame cells may take taken, but for those kept,
/// a new cell still starts and runs; nothing leaks.
fn kept_images_give_way_to_cells() {
    let before = memory_balance();
    run_expected("libc_hello"); // kept loaded from now on
    run_expected("libc_float");
    let ran =
        without_free_frames(|| crate::cell::run(crate::cell::test_image("hello"), &[b"hello"]));
    let (ending, output) = ran.expect("the cell starts");
    assert_eq!(ending, Ending::Exit(0));
    assert_eq!(output, b"hello from a cell\n");
    drop(output);
    assert_eq!(memory_balance(), before, "nothing leaked");
}

/// A CPU short of frames while another one drops what is kept loaded gets
/// a frame of those, though it finds nothing left to drop itself.
fn what_another_cpu_drops_is_enough() {
    if crate::smp::count() == 1 {
        return;
    }
    crate::cell::drop_images();
    let spare = memory::alloc_for_cell(1).expect("a frame");
    assert!(without_free_frames(|| {
        crate::cell::takes_what_another_cpu_drops(spare)
    }));
}

/// A cell started from a kept executable is a cell like any other: it is
/// suspended, resumed and forked, and every copy runs to its end.
fn a_cell_from_a_kept_image_suspends_resumes_and_forks() {
    let mut host = Host::new();
    let first = forkme_ready(&mut host);
    assert!(host.kill(first)); // `forkme` is kept loaded from now on
    let parent = forkme_ready(&mut host);
    let snapshot = host.suspend(parent).expect("live");
    let resumed = host
        .resume(snapshot, Resume::Lazy, true, true)
        .expect("resume");
    let children = host.fork(resumed, 2).expect("fork");
    host.run(|_| false);
    for id in [resumed].into_iter().chain(children) {
        assert_eq!(ended(&host, id), (Ending::Exit(0), "own ok\n".into()));
    }
}
