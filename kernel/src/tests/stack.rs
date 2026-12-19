//! A cell's stack mapped on demand from its first page (change
//! `lazy-cell-stack`).

use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_spawn_maps_only_the_stack_pages_its_arguments_take),
    ktest_case!(deep_stack_after_spawn_grows_through_forks_and_resumes),
];

/// A cell starts with the stack pages its initial stack takes and no more:
/// arguments one and two pages longer cost exactly one and two frames more
/// (before, every spawn mapped 16 pages, whatever its arguments).
fn a_spawn_maps_only_the_stack_pages_its_arguments_take() {
    let round = || {
        let mut host = Host::new();
        let long = alloc::vec![b'a'; 5000];
        let longer = alloc::vec![b'a'; 9000];
        // Spawned, never stepped: none of them runs.
        let charged: Vec<u64> = [&[][..], &[&long[..]], &[&longer[..]]]
            .iter()
            .map(|args| {
                let id = spawn(&mut host, "deep", args);
                host.charged_frames(id).expect("live")
            })
            .collect();
        assert_eq!(
            [charged[1] - charged[0], charged[2] - charged[0]],
            [1, 2],
            "frames charged at spawn: {charged:?}"
        );
    };
    round();
    let before = memory_balance();
    round();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell that touches 48 KiB of stack after its spawn and 512 KiB more
/// later runs as on Linux, its stack charged to it a page at a time;
/// forked, frozen as a template, suspended and resumed (eagerly, lazily,
/// and from its snapshot's bytes) with its stack partly mapped, every copy
/// finds its frames intact and grows its stack further on its own; every
/// frame comes back.
fn deep_stack_after_spawn_grows_through_forks_and_resumes() {
    fn ready(host: &mut Host) -> u32 {
        let id = spawn(host, "deep", &[]);
        host.run_to_pause(id, b"deep", Pause::Waits)
            .unwrap_or_else(|why| panic!("{why}"));
        id
    }
    let before = memory_balance();
    let mut host = Host::new();
    let first = spawn(&mut host, "deep", &[]);
    let at_spawn = host.charged_frames(first).expect("live");
    host.run_to_pause(first, b"deep", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    let grown = host.charged_frames(first).expect("live") - at_spawn;
    assert!(grown >= 12, "48 KiB of stack charged as it grew: {grown}");

    let mut copies = host.fork(first, 2).expect("fork");
    let template = ready(&mut host);
    assert!(host.freeze(template));
    copies.push(
        host.spawn_from_template(template, true, false)
            .expect("copy"),
    );
    for mode in [Resume::Eager, Resume::Lazy] {
        let id = ready(&mut host);
        let snapshot = host.suspend(id).expect("live");
        copies.push(host.resume(snapshot, mode, true, false).expect("resume"));
    }
    let id = ready(&mut host);
    let crc = crate::arch::mem::crc32c;
    let bytes = host.suspend(id).expect("live").export(&DirectMap, crc);
    let snapshot = Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid");
    copies.push(
        host.resume(snapshot, Resume::Lazy, true, false)
            .expect("load"),
    );
    host.run(|_| false);
    for id in [first].into_iter().chain(copies) {
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        assert!(out.ends_with("deep ok\n"), "{out}");
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}
