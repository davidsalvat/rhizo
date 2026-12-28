//! Loads read in parts once their bytes came (design D6 of
//! `speed-up-snapshot-transfers`).

use super::*;
use crate::arch::mem::crc32c;
use crate::cell::{Loaded, Members, Stream, Transfer};
use rhizo_cell::quota::Quota;
use rhizo_mm::paging::PageSize;
use rhizo_snapshot::bundle;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_load_is_read_in_small_parts),
    ktest_case!(a_load_with_a_wrong_last_byte_leaves_nothing),
    ktest_case!(memory_may_run_out_while_a_load_is_read),
    ktest_case!(a_load_goes_back_after_any_part),
    ktest_case!(a_loaded_cell_has_the_same_limit),
];

/// The most of a file that a part copies.
const PART: usize = 256 << 10;

/// The files of `ballast`, whose 8 MiB are in 2 MiB pages beside small ones,
/// and of a subtree with it above and below.
fn files(host: &mut Host) -> [Vec<u8>; 2] {
    let id = spawn(host, "ballast", &[]);
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    let large = (0..snapshot.pages()).any(|i| snapshot.page(i).size == PageSize::Large);
    assert!(large, "a 2 MiB page");
    let file = snapshot.export(&DirectMap, crc32c);
    drop(snapshot);
    let members = [(None, file.clone()), (Some(0), file.clone())];
    let bundle = bundle::encode(arch::user::MACHINE, &members, crc32c);
    [file, bundle]
}

/// The members of what was loaded.
fn members(loaded: Loaded) -> Members {
    match loaded {
        Loaded::File(snapshot) => alloc::vec![(None, snapshot)],
        Loaded::Bundle(members) => members,
    }
}

/// Moves `stream` a part, as with no time given to its turn.
fn part(host: &mut Host, stream: &mut Stream) -> Option<Result<(), Transfer>> {
    host.part(stream, 0)
}

/// Spec `control-plane`, "Cells between the parts of a large load": read
/// with no time given to each turn, a file with small and large pages takes
/// a turn for each 256 KiB at least, and what is loaded is the same file;
/// the cell goes on where it was.
fn a_load_is_read_in_small_parts() {
    let before = memory_balance();
    let mut host = Host::new();
    for file in files(&mut host) {
        let mut stream = Stream::holding(&file).expect("room");
        let mut turns = 0;
        let end = loop {
            turns += 1;
            if let Some(end) = part(&mut host, &mut stream) {
                break end;
            }
        };
        assert_eq!(end, Ok(()));
        assert!(turns > file.len() / PART, "{turns} turns");
        let read = members(stream.loaded().expect("whole").0);
        let whole: Vec<_> = read
            .iter()
            .map(|(up, s)| (*up, s.export(&DirectMap, crc32c)))
            .collect();
        match read.len() {
            1 => assert!(whole[0].1 == file),
            _ => assert!(bundle::encode(arch::user::MACHINE, &whole, crc32c) == file),
        }
        for (_, snapshot) in read {
            let id = host.resume(snapshot, Resume::Lazy, true, false);
            let id = id.expect("resume");
            host.run(|_| false);
            assert_eq!(ended(&host, id).0, Ending::Exit(0));
        }
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Spec `control-plane`, "Wrong last byte": refused for the checksum, in a
/// file and in a bundle, before a frame is taken.
fn a_load_with_a_wrong_last_byte_leaves_nothing() {
    let mut host = Host::new();
    let files = files(&mut host);
    let before = memory_balance();
    for file in &files {
        let mut bad = file.clone();
        *bad.last_mut().expect("bytes") ^= 1;
        let mut stream = Stream::holding(&bad).expect("room");
        let error = host.read_all(&mut stream).err();
        assert_eq!(error, Some(Transfer::File(FormatError::Checksum)));
        drop((stream, bad));
        assert_eq!(memory_balance(), before, "every frame back");
    }
}

/// Spec `control-plane`, "Memory runs out half way": with nothing free from
/// some part on, the load is refused for memory, a cell that waits is as it
/// was, and all comes back.
fn memory_may_run_out_while_a_load_is_read() {
    let mut host = Host::new();
    let [file, _] = files(&mut host);
    let idle = spawn(&mut host, "idle", &[]);
    while host.output(idle) != Some(b"idle\n") {
        host.step();
    }
    let before = memory_balance();
    for parts in [0, 3, 12, 25] {
        let mut stream = Stream::holding(&file).expect("room");
        for _ in 0..parts {
            assert_eq!(part(&mut host, &mut stream), None);
        }
        let error = short_of_frames(16, || host.read_all(&mut stream).err());
        assert_eq!(error, Some(Transfer::File(FormatError::NoMemory)));
        drop(stream);
        assert!(host.finished(idle).is_none(), "it goes on");
        assert_eq!(memory_balance(), before, "every frame back");
    }
    assert!(host.kill(idle));
}

/// Spec `control-plane`, "Let go at any part": ended after some number of
/// parts, or refused once it was whole, all it held is back when it is over.
fn a_load_goes_back_after_any_part() {
    let mut host = Host::new();
    let files = files(&mut host);
    let before = memory_balance();
    for file in &files {
        let mut parts = 0;
        loop {
            let mut stream = Stream::holding(file).expect("room");
            let whole = (0..parts).any(|_| part(&mut host, &mut stream).is_some());
            match whole {
                true => {
                    let loaded = stream.loaded().expect("whole").0;
                    stream.take_back(loaded);
                }
                false => stream.end(),
            }
            let end = loop {
                if let Some(end) = part(&mut host, &mut stream) {
                    break end;
                }
            };
            assert_eq!(end, Err(Transfer::Cut));
            // The frames, and all but the empty tables of pieces and members.
            let live = crate::heap::stats().live;
            assert_eq!(free_or_in_heap(), before.0, "after {parts}");
            assert!(
                live <= before.1 + 2,
                "{live} blocks after {parts}, {} before",
                before.1
            );
            drop(stream);
            if whole {
                break;
            }
            parts += 1 + parts / 8; // each is stopped at in the host's tests
        }
        assert!(parts > file.len() / PART);
        assert_eq!(memory_balance(), before, "every frame back");
    }
}

/// Spec `control-plane`, "One page short": with a limit one page below what
/// it takes, and with just that, a cell whose file was read in parts does as
/// one whose file was read whole. Once it ends, nothing stays set aside for
/// it.
fn a_loaded_cell_has_the_same_limit() {
    let mut host = Host::new();
    let [file, _] = files(&mut host);
    let aside = memory::RESERVE.promised();
    let mut run = |parts: bool, how, limit: Option<u64>| {
        let mut snapshot = match parts {
            true => host.read_snapshot(&file),
            false => Snapshot::from_bytes(file.clone(), arch::user::MACHINE, crc32c),
        }
        .expect("valid");
        if let Some(frames) = limit {
            snapshot.cap_quota(Quota {
                memory: frames * FRAME_SIZE,
                ..Quota::NONE
            });
        }
        let id = host.resume(snapshot, how, true, false).ok()?;
        // Those the snapshot holds already are fewer to set aside, not to count.
        let counted = host.counted_frames(id)?;
        host.run(|_| false);
        assert_eq!(memory::RESERVE.promised(), aside, "{how:?}, {limit:?}");
        let (ending, out) = ended(&host, id);
        Some((counted, ending, out))
    };
    let all = run(false, Resume::Eager, None).expect("no limit").0;
    for limit in [all - 1, all] {
        for how in [Resume::Eager, Resume::Lazy] {
            let whole = run(false, how, Some(limit));
            let parts = run(true, how, Some(limit));
            assert_eq!(parts, whole, "{limit} frames of {all}");
        }
    }
}
