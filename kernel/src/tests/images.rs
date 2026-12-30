//! Executables kept loaded (change `add-image-cache`).

use super::*;
use rhizo_cap::{Limits, Spec};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(an_image_spawned_again_starts_fresh),
    ktest_case!(kept_images_give_way_to_cells),
    ktest_case!(what_another_cpu_drops_is_enough),
    ktest_case!(a_request_memory_cannot_serve_drops_nothing),
    ktest_case!(a_request_that_fits_drops_only_what_it_needs),
    ktest_case!(what_becomes_unused_serves_a_request_refused_before),
    ktest_case!(a_cell_within_its_limit_drops_nothing),
    ktest_case!(a_parked_cell_drops_only_what_its_tables_lack),
    ktest_case!(children_made_again_and_again_drop_nothing),
    ktest_case!(a_child_past_the_reserve_is_refused),
    ktest_case!(a_list_of_shared_pages_is_asked_for),
    ktest_case!(a_queue_fills_with_a_quarter_of_the_reserve),
    ktest_case!(cells_get_what_they_were_promised_as_the_reserve_goes),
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
pub(super) fn without_free_frames<T>(f: impl FnOnce() -> T) -> T {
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

/// A published page of a file that no cell uses, until `withdraw_pages`.
fn unused_page() -> Vec<rhizo_fs::Page> {
    let mut files = rhizo_fs::Fs::new();
    let mut page = [0u8; 4096];
    page[..4].copy_from_slice(b"\x7fELF");
    files.put_file(b"/page", &page).expect("file");
    crate::cell::publish_files(&mut files)
}

/// What is kept loaded and no cell uses: two executables and [`unused_page`].
fn unused_programs(host: &mut Host) -> Vec<rhizo_fs::Page> {
    let pages = unused_page();
    for name in ["libc_hello", "libc_float"] {
        let id = spawn(host, name, &[name.as_bytes()]);
        assert!(host.kill(id));
    }
    pages
}

/// The executables and the file pages kept loaded.
fn kept() -> (Vec<rhizo_cell::images::Key>, usize) {
    (crate::cell::kept_images(), crate::cell::kept_pages())
}

fn asker(host: &mut Host, memory: Option<u64>, asks: &[&[u8]]) -> u32 {
    let id = spawn(host, "asks", asks);
    if let Some(memory) = memory {
        let quota = Quota {
            memory,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(id, quota, 1));
    }
    until(host, id, b"ready\n");
    id
}

fn until(host: &mut Host, id: u32, says: &[u8]) {
    while !host.output(id).is_some_and(|out| out.ends_with(says)) || !host.asleep(id) {
        assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
        host.step();
    }
}

fn asks(host: &mut Host, id: u32, says: &[u8]) {
    assert!(host.wake(id));
    until(host, id, says);
}

/// Spec `cells`, "A request that cannot be served": requests refused again and
/// again, by a limit or by memory, of a cell with a limit and of one without,
/// with memory free and with none, leave what is kept loaded as it is.
fn a_request_memory_cannot_serve_drops_nothing() {
    let mut host = Host::new();
    let pages = unused_programs(&mut host);
    let past: [&[u8]; 4] = [
        b"refused:4096",
        b"refused:65536",
        b"refused:1073741824",
        b"over:8192",
    ];
    for free in [true, false] {
        let cells = [
            asker(&mut host, Some(4 << 20), &past),
            asker(&mut host, None, &past[2..3]),
            // More than what is kept would free.
            asker(&mut host, None, &[if free { past[2] } else { past[1] }]),
        ];
        let was = kept();
        assert!(was.0.len() >= 2 && was.1 == 1, "{was:?}");
        let ask = |host: &mut Host| cells.map(|id| asks(host, id, b"done\n"));
        if free {
            ask(&mut host);
        } else {
            without_free_frames(|| ask(&mut host));
        }
        assert_eq!(kept(), was, "memory free: {free}");
        assert!(cells.map(|id| host.kill(id)).iter().all(|&k| k));
    }
    crate::cell::withdraw_pages(&pages);
}

/// Spec `cells`, "Memory runs short": with no frame free, a cell without a
/// limit gets what the file pages and the older executable give, and the newer
/// one stays.
fn a_request_that_fits_drops_only_what_it_needs() {
    let mut host = Host::new();
    let pages = unused_programs(&mut host);
    let id = asker(&mut host, None, &[b"given:16"]);
    let was = kept();
    without_free_frames(|| asks(&mut host, id, b"done\n"));
    let now = kept();
    assert_eq!(now.1, 0, "the file page first");
    assert_eq!(now.0, was.0[1..], "then the oldest executable alone");
    assert!(host.kill(id));
    crate::cell::withdraw_pages(&pages);
}

/// A request refused while a cell maps all that is kept loaded is served once
/// that cell has ended: what was found then is not held against it. Both cells
/// sleep but for what the asker is woken for.
fn what_becomes_unused_serves_a_request_refused_before() {
    let mut host = Host::new();
    let id = asker(&mut host, None, &[b"refused:256", b"wake", b"given:256"]);
    // It waits for input that never comes.
    let mut files = rhizo_fs::Fs::new();
    files.host_input().expect("standard input");
    let wasm = crate::cell::test_image("wasm");
    let user = host.spawn_with_files(wasm, &[b"wasm"], files, true, false);
    let user = user.expect("spawn wasm");
    while !host.waits(user) {
        host.step();
    }
    // What stays is what they map.
    crate::cell::drop_images();
    let was = kept();
    assert!(!was.0.is_empty() && was.1 == 0, "{was:?}");
    without_free_frames(|| {
        asks(&mut host, id, b"more\n");
        assert_eq!(kept(), was, "all of it is mapped");
        let free = memory::free_for_cells();
        assert!(host.kill(user));
        // What the cell itself held is not for the request.
        let mut held = u64::MAX;
        while memory::free_for_cells() > free {
            let frame = memory::alloc_for_cell(1).expect("free");
            DirectMap.write_u64(frame, held);
            held = frame;
        }
        asks(&mut host, id, b"done\n");
        while held != u64::MAX {
            let next = DirectMap.read_u64(held);
            memory::with_frames(|f| f.free_contiguous(held, 1));
            held = next;
        }
    });
    assert!(host.kill(id));
}

/// Spec `cells`, "A parked cell": with no frame free, one with a limit is
/// given its page tables and nothing kept loaded goes; one without stays
/// parked if all that is kept would not hold them, and that stays too, whether
/// the host needs it, a signal comes or it wakes; with more kept, only what
/// they lack goes.
fn a_parked_cell_drops_only_what_its_tables_lack() {
    crate::cell::drop_images();
    let mut host = Host::new();
    let limited = asker(&mut host, Some(4 << 20), &[b"given:1"]);
    let open = asker(&mut host, None, &[b"given:1"]);
    crate::cell::drop_images();
    let pages = unused_programs(&mut host);
    for id in [limited, open] {
        super::density::park_when_waiting(&mut host, id);
    }
    let was = kept();
    without_free_frames(|| {
        assert!(host.suspend(limited).is_some(), "it has its tables");
    });
    assert_eq!(kept(), was, "with a limit");
    without_free_frames(|| asks(&mut host, open, b"done\n"));
    let now = kept();
    assert_eq!((&now.0[..], now.1), (&was.0[1..], 0), "without");
    assert!(host.kill(open));
    crate::cell::withdraw_pages(&pages);
    crate::cell::drop_images();

    // One that shares with its copy, as cells with a limit do, and lost its
    // limit since.
    let shares = asker(&mut host, Some(4 << 20), &[b"given:1"]);
    let copy = host.fork(shares, 1).expect("a copy")[0];
    assert!(host.set_quota(shares, Quota::NONE));
    crate::cell::drop_images();
    let pages = unused_programs(&mut host);
    super::density::park_when_waiting(&mut host, shares);
    without_free_frames(|| asks(&mut host, shares, b"done\n"));
    assert_eq!(kept().0.len(), 1, "one that shares");
    for id in [shares, copy] {
        assert!(host.kill(id));
    }
    crate::cell::withdraw_pages(&pages);
    crate::cell::drop_images();

    let open = asker(&mut host, None, &[b"given:1"]);
    crate::cell::drop_images();
    // One page, which holds one of the tables.
    let pages = unused_page();
    super::density::park_when_waiting(&mut host, open);
    assert_eq!(kept(), (Vec::new(), 1));
    without_free_frames(|| {
        assert!(host.fork(open, 1).is_none(), "refused");
        assert_eq!(kept().1, 1, "asked by the host");
        assert!(Host::file_signal(open, 17), "filed");
        host.post_notices();
        host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
        assert!(host.is_parked(open), "it waits on");
        assert_eq!(kept().1, 1, "sent a signal");
    });
    assert!(host.kill(open));
    crate::cell::withdraw_pages(&pages);
}

/// Spec `cells`, "Within its limit": what a limit leaves is set aside, so with
/// no other frame free a cell and its copy take all of theirs, in one request
/// and page by page, with files and copies of what they share, and what is kept
/// loaded stays, also as they are suspended. The host resumes them, which may
/// drop what it is short of, and they run on.
fn a_cell_within_its_limit_drops_nothing() {
    let mut host = Host::new();
    let pages = unused_programs(&mut host);
    let parent = spawn(&mut host, "idle", &[]);
    until(&mut host, parent, b"idle\n");
    let quota = Quota {
        memory: 24 << 20,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 4));
    let steps: [&[u8]; 9] = [
        b"before:2048",
        b"pages:1024",
        b"wake",
        b"file:512",
        b"wake",
        b"again",
        b"grows:1024",
        b"wake",
        b"keeps:1024",
    ];
    let id = spawn(&mut host, "asks", &steps);
    let limits = Limits {
        memory: 8 << 20,
        cpu_ns: 1 << 40,
        sockets: 16,
        cells: 0,
    };
    let spec = Spec {
        limits,
        ..Spec::default()
    };
    host.adopt(id, parent, spec, rhizo_cap::Actor::Host)
        .expect("placed");
    until(&mut host, id, b"ready\n");
    let copy = host.fork(id, 1).expect("fork")[0];
    let was = kept();
    let cells = [id, copy];
    without_free_frames(|| {
        for (step, says) in [b"more\n", b"more\n", b"more\n", b"done\n"]
            .into_iter()
            .enumerate()
        {
            for id in cells {
                asks(&mut host, id, says);
                assert_eq!(kept(), was, "step {step} of cell {id}");
            }
        }
        for (id, mode) in cells.into_iter().zip([Resume::Eager, Resume::Lazy]) {
            let was = kept();
            let snapshot = host.suspend(id).expect("suspended");
            assert_eq!(kept(), was, "suspended");
            let resumed = host.resume(snapshot, mode, true, false);
            let id = resumed.unwrap_or_else(|_| panic!("no room to resume"));
            assert!(host.wake(id));
            while host.finished(id).is_none() {
                host.step();
            }
            assert_eq!(ended(&host, id).0, Ending::Exit(0));
        }
    });
    crate::cell::withdraw_pages(&pages);
}

/// Spec `cells`, "A list as long as what cells hold": while a large template is
/// published, a cell with a limit promotes its child with fewer frames beside a
/// quarter of the kernel's reserve than the list of the shared pages takes. It
/// is refused and nothing has changed; with the reserve back it is served.
fn a_list_of_shared_pages_is_asked_for() {
    const MIB: u64 = 1 << 20;
    let mut host = Host::new();
    // Mapped one at a time: small pages, each in the list.
    let large = asker(&mut host, None, &[b"pages:40960"]);
    assert!(host.wake(large));
    until(&mut host, large, b"done\n");
    assert!(host.freeze(large));
    assert_eq!(host.publish(large, false), Ok(()));
    let pages = unused_programs(&mut host);
    let [top, moved] = [(); 2].map(|()| spawn(&mut host, "idle", &[]));
    let quota = Quota {
        memory: 16 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(top, quota, 1));
    let spec = Spec {
        limits: Limits {
            memory: 4 * MIB,
            cpu_ns: u64::MAX,
            sockets: 0,
            cells: 0,
        },
        ..Spec::default()
    };
    let by = rhizo_cap::Actor::Cell(top);
    host.adopt(moved, top, spec, rhizo_cap::Actor::Host)
        .expect("placed");
    let was = (kept(), memory::RESERVE.frames());
    without_free_frames(|| {
        let whole = memory::reserve_left();
        let mut taken = Vec::with_capacity(whole as usize);
        take_reserve(&mut taken, whole / 4 + 8);
        let mut left = None;
        for _ in 0..3 {
            let refused = host.reparent(moved, rhizo_cap::HOST, by);
            assert_eq!(refused, Err(rhizo_cap::Error::NoMemory));
            assert_eq!(host.tree().get(moved).map(|n| n.parent()), Some(top));
            assert_eq!((kept(), memory::RESERVE.frames()), was);
            // The first one leaves the heap a page larger at most.
            let left = *left.get_or_insert(memory::reserve_left());
            assert_eq!(memory::reserve_left(), left, "nothing taken");
            assert!(left + 1 >= whole / 4 + 8, "{left} left");
        }
        for frame in taken {
            memory::with_frames(|f| f.free_contiguous(frame, 1));
        }
        host.reparent(moved, rhizo_cap::HOST, by).expect("moved");
        assert_eq!(kept(), was.0, "served");
    });
    assert!(host.kill(top) && host.kill(moved) && host.drop_template(large));
    crate::cell::withdraw_pages(&pages);
}

/// Spec `cells`, "Within its limit": a queue that a cell with a limit counts
/// fills while little more than a quarter of the kernel's reserve is left, and
/// drops nothing.
fn a_queue_fills_with_a_quarter_of_the_reserve() {
    let mut host = Host::new();
    let pages = unused_programs(&mut host);
    let id = asker(&mut host, Some(1 << 20), &[b"pipe:60"]);
    let was = kept();
    without_free_frames(|| {
        let whole = memory::reserve_left();
        let mut taken = Vec::with_capacity(whole as usize);
        take_reserve(&mut taken, whole / 4 + 32);
        assert!(host.wake(id));
        while !host.asleep(id) {
            assert!(host.finished(id).is_none(), "{:?}", ended(&host, id));
            host.step();
        }
        assert_eq!(kept(), was);
        for frame in taken {
            memory::with_frames(|f| f.free_contiguous(frame, 1));
        }
    });
    assert!(host.kill(id));
    crate::cell::withdraw_pages(&pages);
}

/// Takes frames, as the kernel's heap would, until `leave` are left of its
/// reserve.
pub(super) fn take_reserve(taken: &mut Vec<u64>, leave: u64) {
    while memory::reserve_left() > leave {
        taken.extend(memory::with_frames(|f| f.alloc_contiguous(1)).flatten());
    }
}

/// Spec `cells`, "Less than a quarter of the reserve": two cells with a limit
/// take all they were promised, page by page, while the kernel takes its
/// reserve to the last frame. None is refused. Nothing kept loaded goes before
/// a quarter of the reserve is left, then what makes up for it, once; and what
/// went is not loaded again for a cell that asks for it.
fn cells_get_what_they_were_promised_as_the_reserve_goes() {
    crate::cell::drop_images();
    let mut host = Host::new();
    let pages = unused_programs(&mut host);
    let steps: [&[u8]; 3] = [b"pages:4096", b"wake", b"pages:3072"];
    let ids = [(); 2].map(|()| asker(&mut host, Some(8 << 20), &steps));
    // A cell that is refused a page ends. What it prints is not looked at: past
    // a quarter of the reserve the kernel keeps no more of it.
    let takes = |host: &mut Host, id, beside: &mut dyn FnMut()| {
        assert!(host.wake(id));
        while !host.asleep(id) {
            assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
            beside();
            host.step();
        }
    };
    let was = kept();
    without_free_frames(|| {
        let whole = memory::reserve_left();
        let mut taken = Vec::with_capacity(whole as usize);
        take_reserve(&mut taken, whole / 4);
        takes(&mut host, ids[0], &mut || ());
        assert_eq!(kept(), was, "with a quarter left");
        // The page of a file and the oldest program make up for these, not
        // what the heap has idle by now.
        crate::heap::trim();
        take_reserve(&mut taken, whole / 4 - 2);
        takes(&mut host, ids[1], &mut || ());
        let now = kept();
        assert_eq!((&now.0[..], now.1), (&was.0[1..], 0), "just what was short");
        let image = crate::cell::test_image("libc_hello");
        let again = host.spawn(image, &[b"libc_hello"], true, false);
        assert!(again.is_err(), "no room to load it");
        assert_eq!(kept(), now, "nor anything dropped for it");
        // The rest goes as one cell takes its last pages, and is gone as the
        // other does.
        takes(&mut host, ids[0], &mut || {
            let left = memory::reserve_left();
            take_reserve(&mut taken, left.saturating_sub(64));
        });
        take_reserve(&mut taken, 0);
        takes(&mut host, ids[1], &mut || ());
        for frame in taken {
            memory::with_frames(|f| f.free_contiguous(frame, 1));
        }
    });
    assert!(ids.iter().all(|&id| host.kill(id)));
    crate::cell::withdraw_pages(&pages);
}

/// `n` roots with a memory limit and `weight`, asleep, each of which asks
/// for a child when it is woken, and says so if that is refused.
fn askers(host: &mut Host, n: usize, weight: u16) -> Vec<u32> {
    let ids: Vec<u32> = (0..n)
        .map(|_| {
            let id = spawn(host, "asker", &[b"child", b"goes-on"]);
            host.grant_kernel(id, rhizo_control::cell::kernel::SPAWN)
                .expect("kernel endpoint");
            let spec = Spec {
                weight,
                limits: Limits {
                    memory: 16 << 20,
                    cpu_ns: u64::MAX,
                    sockets: 32,
                    cells: 1,
                },
                ..Spec::default()
            };
            host.place(id, rhizo_cap::HOST, spec, 0).expect("placed");
            id
        })
        .collect();
    all_asleep(host, &ids);
    drop(host.take_finished()); // the programs unused
    ids
}

fn all_asleep(host: &mut Host, ids: &[u32]) {
    while !ids.iter().all(|&id| host.asleep(id)) {
        host.step();
    }
}

/// Spec `cells`, "Within its limit": with no other frame free, cells with a
/// limit make children again and again, all at once, sharing the CPU round
/// robin and by weight. What is kept loaded stays, and the kernel's reserve
/// is where it was.
fn children_made_again_and_again_drop_nothing() {
    for (n, weight) in [(1, 100), (1, 300), (4, 100), (4, 300)] {
        let mut host = Host::new();
        let pages = unused_programs(&mut host);
        let ids = askers(&mut host, n, weight);
        assert_eq!(host.shares_by_weight(), weight != 100);
        let was = kept();
        without_free_frames(|| {
            let quarter = memory::reserve_left() / 4;
            let mut first = 0;
            for round in 0..40 {
                for &id in &ids {
                    assert!(host.wake(id));
                }
                let mut done = 0;
                while done < n || !ids.iter().all(|&id| host.asleep(id)) {
                    host.step();
                    for f in host.take_finished() {
                        assert_eq!(f.ending, Ending::Exit(0), "a child");
                        done += 1;
                    }
                    assert!(
                        memory::reserve_left() >= quarter,
                        "{} of {quarter} left",
                        memory::reserve_left()
                    );
                }
                assert_eq!(kept(), was, "{n} of weight {weight}, round {round}");
                match round {
                    4 => first = memory::reserve_left(),
                    5.. => assert!(
                        memory::reserve_left() + 2 >= first,
                        "{first}, then {}",
                        memory::reserve_left()
                    ),
                    _ => {}
                }
            }
        });
        for id in ids {
            assert_eq!(host.output(id), Some(&b""[..]), "none refused");
            assert!(host.kill(id));
        }
        crate::cell::withdraw_pages(&pages);
    }
}

/// Spec `cells`, "Within its limit": with a quarter of the kernel's reserve
/// left, a cell with a limit is refused a child. Nothing changed: no child, no
/// memory taken, what is kept loaded there. With the reserve back it gets one.
fn a_child_past_the_reserve_is_refused() {
    for weight in [100, 300] {
        let mut host = Host::new();
        let pages = unused_programs(&mut host);
        let id = askers(&mut host, 1, weight)[0];
        let was = kept();
        without_free_frames(|| {
            let quarter = memory::reserve_left() / 4;
            let mut taken = Vec::with_capacity(memory::reserve_left() as usize);
            let left = memory::reserve_left();
            take_reserve(&mut taken, quarter);
            assert!(taken.len() as u64 >= left - quarter);
            let before = memory::reserve_left();
            for _ in 0..3 {
                assert!(host.wake(id));
                all_asleep(&mut host, &[id]);
                let made = host.tree().children(id).count() + host.take_finished().len();
                assert_eq!(made, 0, "weight {weight}");
                assert_eq!(kept(), was, "weight {weight}");
                assert!(
                    memory::reserve_left() + 2 >= before,
                    "{before}, then {}",
                    memory::reserve_left()
                );
            }
            for frame in taken {
                memory::with_frames(|f| f.free_contiguous(frame, 1));
            }
            assert!(host.wake(id));
            all_asleep(&mut host, &[id]);
            while host.take_finished().is_empty() {
                host.step();
            }
            assert_eq!(kept(), was, "served");
        });
        assert!(host.kill(id));
        crate::cell::withdraw_pages(&pages);
    }
}
