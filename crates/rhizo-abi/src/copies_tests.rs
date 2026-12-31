//! Host tests of calls that change files a cell shares with its copies
//! (spec `isolation`, "Copies of shared files ask for memory"), with a
//! kernel that has no memory for them.

use super::tests::{DATA, World};
use super::*;
use rhizo_fs::{EpollOp, OpenFlags};

const AT_FDCWD: u64 = -100i64 as u64;
/// Where the tests put paths and other arguments.
const A: u64 = DATA + 0x800;
const B: u64 = DATA + 0x900;

/// Descriptors of [`files`].
const FILE: u64 = 3;
const PIPE_R: u64 = 4;
const PIPE_W: u64 = 5;
const EVENT: u64 = 6;
const EPOLL: u64 = 7;
const DIR: u64 = 8;

/// A cell holding something of each kind that is shared and changed: a
/// directory with names, an open file, a pipe with bytes, an event counter
/// and an `epoll` instance with an event once, and the arguments in memory.
fn world(arch: Arch) -> World {
    let mut w = World::new(arch);
    let fs = &mut w.fs;
    fs.mkdir(None, b"/d").unwrap();
    for i in 0..100 {
        fs.mkdir(None, format!("/d/{i}").as_bytes()).unwrap();
    }
    fs.put_file(b"/f", &[1; 20_000]).unwrap();
    let rw = OpenFlags {
        read: true,
        write: true,
        ..OpenFlags::default()
    };
    fs.open(None, b"/f", rw, 2).unwrap();
    let (_, wr) = fs.pipe(true, false).unwrap();
    fs.write_pipe(wr, &[2; 3000]).unwrap();
    fs.eventfd(3, false, true, false).unwrap();
    fs.epoll_create(false).unwrap();
    const ONCE: u32 = 1 << 30;
    fs.epoll_ctl(EPOLL as u32, EpollOp::Add, EVENT as u32, 1 | ONCE, 9)
        .unwrap();
    let dir = OpenFlags {
        read: true,
        directory: true,
        ..OpenFlags::default()
    };
    assert_eq!(u64::from(fs.open(None, b"/d", dir, 0).unwrap()), DIR);
    w.poke(A, b"/d/new\0");
    w.poke(B, b"/d/5\0");
    w
}

fn encoded(fs: &rhizo_fs::Fs) -> Vec<u8> {
    let mut out = Vec::new();
    fs.encode(&mut out);
    out
}

/// No call, whatever its number, copies the tables a cell shares with a
/// copy of it when the kernel has no memory for them: those that would are
/// refused. It has some for anything else, which a call may ask for first.
#[test]
fn no_call_copies_shared_tables_without_memory() {
    for arch in [Arch::Aarch64, Arch::X86_64] {
        for nr in 0..500 {
            let fds = [1, FILE, PIPE_R, PIPE_W, EVENT, EPOLL, DIR];
            let on_fds = fds.iter().flat_map(|&fd| {
                [
                    [fd, DATA, 8, 0, 0, 0],
                    [fd, 0, DATA, 8, 0, 0],
                    [fd, 0x5421, A, 0, 0, 0],
                    [fd, 9, 0, 0, 0, 0],
                    [fd, 2, 1, 0, 0, 0],
                    [fd, 4, 0x800, 0, 0, 0],
                ]
            });
            let others = [
                [A, 0o102, 0, 0, 0, 0],
                [AT_FDCWD, A, 0o102, 0, 0, 0],
                [B, A, 0, 0, 0, 0],
                [AT_FDCWD, B, AT_FDCWD, A, 0, 0],
                [AT_FDCWD, B, 0x200, 0, 0, 0],
                [1, 1, 0, DATA, 0, 0],
                [2, 1, 0, DATA, 0, 0],
                [DATA, 0, 0, 0, 0, 0],
                [1, 0, 0, 0, 0, 0],
            ];
            for args in on_fds.chain(others) {
                let mut w = world(arch);
                let source = w.fs.clone();
                w.services.no_copies = true;
                let (got, _) = w.call(nr, &args);
                assert!(
                    w.fs.shares_with(&source),
                    "{arch:?} call {nr} {args:x?} copied the tables: {got}"
                );
            }
        }
    }
}

/// Each call that changes what a copy shares, refused for the tables, then
/// for what it changes in them, and working once there is memory. A refusal
/// changes nothing and keeps no memory set aside.
#[test]
fn calls_on_shared_files_are_refused_and_then_work() {
    // Name, number, arguments, and what it returns with memory.
    let calls: [(&str, u64, &[u64], i64); 16] = [
        ("openat", 56, &[AT_FDCWD, A, 0o102], 9),
        ("mkdirat", 34, &[AT_FDCWD, A, 0], 0),
        ("symlinkat", 36, &[B, AT_FDCWD, A], 0),
        ("unlinkat", 35, &[AT_FDCWD, B, 0x200], 0),
        ("renameat2", 276, &[AT_FDCWD, B, AT_FDCWD, A, 0], 0),
        ("write", 64, &[FILE, DATA, 100], 100),
        ("pwrite64", 68, &[FILE, DATA, 100, 30_000], 100),
        ("ftruncate", 46, &[FILE, 10_000], 0),
        ("write to a pipe", 64, &[PIPE_W, DATA, 100], 100),
        ("read from a pipe", 63, &[PIPE_R, DATA, 100], 100),
        ("epoll_ctl", 21, &[EPOLL, 1, PIPE_R, DATA], 0),
        ("epoll_pwait", 22, &[EPOLL, DATA, 4, 0, 0], 1),
        ("close of a pipe's end", 57, &[PIPE_R], 0),
        ("close of a watched event", 57, &[EVENT], 0),
        ("close_range", 436, &[PIPE_R, EVENT, 0], 0),
        (
            "dup3 over a pipe's end",
            24,
            &[FILE, PIPE_R, 0],
            PIPE_R as i64,
        ),
    ];
    for (what, nr, args, works) in calls {
        let mut w = world(Arch::Aarch64);
        let source = w.fs.clone();
        let (before, kept) = (encoded(&w.fs), encoded(&source));
        w.services.room = Some(0);
        let tables = match what {
            "write" | "pwrite64" | "ftruncate" => -28, // ENOSPC
            _ => -ENOMEM,
        };
        assert_eq!(w.call(nr, args).0, tables, "{what}: the tables");
        assert!(w.fs.shares_with(&source), "{what}");

        // Tables of its own, by a call that changes nothing else.
        w.services.room = None;
        assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "F_SETFD");
        assert!(!w.fs.shares_with(&source), "{what}");
        let counted = w.frames.kernel;
        assert!(counted > 0, "the tables");
        let (room, refused) = match what {
            // Room for the name (without it: `ENOSPC`) or the bytes on their
            // way (`ENOBUFS`), not for the directory or the pipe.
            "openat" | "mkdirat" | "symlinkat" | "renameat2" | "write to a pipe" => (1000, -ENOMEM),
            "write" | "pwrite64" | "ftruncate" => (0, -28), // ENOSPC
            _ => (0, -ENOMEM),
        };
        w.services.room = Some(room);
        assert_eq!(w.call(nr, args).0, refused, "{what}: what it changes");
        assert_eq!(encoded(&w.fs), before, "{what} changed something");
        assert_eq!(w.frames.kernel, counted, "{what}: counted, and refused");

        w.services.room = None;
        assert_eq!(w.call(nr, args).0, works, "{what}: with memory");
        assert_eq!(w.services.aside, None, "{what}: memory still set aside");
        assert_eq!(encoded(&source), kept, "{what} changed the source");
    }
}

/// A cell past its memory limit goes on with the files a copy shares: only a
/// call that counts more is refused (spec `isolation`, "A cell past its
/// limit goes on with its files").
#[test]
fn a_cell_past_its_limit_goes_on_with_shared_files() {
    let calls: [(&str, u64, &[u64], i64); 5] = [
        ("read", 63, &[FILE, DATA, 100], 100),
        ("read from a pipe", 63, &[PIPE_R, DATA, 100], 100),
        ("close", 57, &[FILE], 0),
        ("unlinkat", 35, &[AT_FDCWD, B, 0x200], 0),
        ("mkdirat", 34, &[AT_FDCWD, A, 0], -28), // ENOSPC
    ];
    for (what, nr, args, got) in calls {
        let mut w = world(Arch::Aarch64);
        // It counts tables of its own, then a copy shares them.
        let source = w.fs.clone();
        assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "F_SETFD");
        let counted = w.frames.kernel;
        let copy = w.fs.clone();
        w.frames.kernel_limit = counted - 1;
        assert_eq!(w.call(nr, args).0, got, "{what}");
        assert!(w.frames.kernel <= counted, "{what} counts more");
        assert_eq!(w.services.aside, None, "{what}: memory still set aside");
        drop((source, copy));
    }
}

/// A file lock is refused for the tables a copy shares, a range then for its
/// place in them, and is the copy's alone once there is memory.
#[test]
fn locks_on_shared_files_are_refused_and_then_work() {
    const FCNTL: u64 = 25;
    let whole = |w: &mut World| w.poke(DATA, &[1u64, 0, 0, 0].map(u64::to_le_bytes).concat());
    let calls: [(u64, &[u64]); 2] = [(32, &[FILE, 2]), (FCNTL, &[FILE, 6, DATA])];
    for (nr, args) in calls {
        let mut w = world(Arch::Aarch64);
        whole(&mut w);
        let mut source = w.fs.clone();
        let kept = encoded(&source);
        w.services.room = Some(0);
        assert_eq!(w.call(nr, args).0, -ENOMEM, "the tables");
        assert!(w.fs.shares_with(&source));

        w.services.room = None;
        assert_eq!(w.call(FCNTL, &[FILE, 2, 0]).0, 0, "tables of its own");
        let (before, counted) = (encoded(&w.fs), w.frames.kernel);
        w.services.room = Some(0);
        if nr == FCNTL {
            assert_eq!(w.call(nr, args).0, -37, "ENOLCK");
            assert_eq!(encoded(&w.fs), before);
            assert_eq!(w.frames.kernel, counted);
            w.services.room = None;
        }
        assert_eq!(w.call(nr, args).0, 0);
        assert_eq!(w.services.aside, None);
        assert_eq!(encoded(&source), kept);
        source.flock(FILE as u32, Some(true), (1, false)).unwrap();
        w.fs.clone_from(&source); // a copy with the lock
        w.services.room = Some(0);
        assert_eq!(w.call(32, &[FILE, 8]).0, -ENOMEM, "nor is it left");
    }
}

/// A volume's lock.
struct Locked(std::sync::Mutex<rhizo_fs::Tree>);

impl rhizo_fs::Lock for Locked {
    fn with(&self, f: &mut dyn FnMut(&mut rhizo_fs::Tables)) {
        f(self.0.lock().unwrap().tables());
    }
    fn tree(&self, f: &mut dyn FnMut(&mut rhizo_fs::Tree)) -> bool {
        f(&mut self.0.lock().unwrap());
        true
    }
    fn copy(&self) -> Option<Box<dyn rhizo_fs::Lock>> {
        let tree = self.0.lock().unwrap().copy();
        Some(Box::new(Locked(tree.into())))
    }
}

/// The same for the files of a view the cell owned and keeps, whose tree its
/// copies share too: calls that read them need no memory; each that changes
/// them is refused for the tree, then for what is in it, and works with
/// memory.
#[test]
fn calls_on_a_kept_volume_are_refused_and_then_work() {
    let calls: [(&str, u64, &[u64], i64); 9] = [
        ("openat", 56, &[AT_FDCWD, A, 0o102], 9),
        ("mkdirat", 34, &[AT_FDCWD, A, 0], 0),
        ("symlinkat", 36, &[B, AT_FDCWD, A], 0),
        ("unlinkat", 35, &[AT_FDCWD, B, 0x200], 0),
        ("renameat2", 276, &[AT_FDCWD, B, AT_FDCWD, A, 0], 0),
        ("chdir", 49, &[B], 0),
        ("write", 64, &[FILE, DATA, 100], 100),
        ("pwrite64", 68, &[FILE, DATA, 100, 30_000], 100),
        ("ftruncate", 46, &[FILE, 10_000], 0),
    ];
    for (what, nr, args, works) in calls {
        let mut w = world(Arch::Aarch64);
        w.fs.rename(None, b"/f", None, b"/d/f").unwrap();
        for fd in [FILE, DIR] {
            w.fs.close(fd as u32).unwrap();
        }
        let volume =
            w.fs.share(b"/d", |t| Box::new(Locked(rhizo_fs::Tree::new(t).into())))
                .unwrap();
        let rw = OpenFlags {
            read: true,
            write: true,
            ..OpenFlags::default()
        };
        let open = |fs: &mut rhizo_fs::Fs| fs.open(None, b"/d/f", rw, 2).map(u64::from);
        assert_eq!(open(&mut w.fs), Ok(FILE));
        assert_eq!(open(&mut w.fs), Ok(DIR));
        drop(w.fs.keep_own(&volume, &mut None).unwrap());
        drop(volume);
        let source = w.fs.clone();
        let kept = encoded(&source);
        assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "tables of its own");
        let (before, counted) = (encoded(&w.fs), w.frames.kernel);

        let refused = match what {
            "write" | "pwrite64" | "ftruncate" => -28, // ENOSPC
            _ => -ENOMEM,
        };
        // The tree is over 1000 bytes, its directory over the rest.
        w.services.room = Some(1000);
        assert_eq!(w.call(63, &[FILE, DATA + 0x400, 100]).0, 100, "read");
        assert_eq!(w.call(79, &[AT_FDCWD, B, DATA + 0x400, 0]).0, 0, "fstatat");
        assert_eq!(w.call(62, &[FILE, 0, 0]).0, 0, "lseek");
        assert_eq!(w.call(nr, args).0, refused, "{what}");
        assert_eq!(w.services.aside, None, "{what}: refused, memory kept");
        assert_eq!(encoded(&w.fs), before, "{what} changed something");
        assert_eq!(w.frames.kernel, counted, "{what}: counted, and refused");

        w.services.room = None;
        assert_eq!(w.call(nr, args).0, works, "{what}: with memory");
        assert_eq!(w.services.aside, None, "{what}: memory still set aside");
        assert_eq!(encoded(&source), kept, "{what} changed the source");
    }
}

/// A write with room for its bytes and not for the copy of the file's block
/// list fails as one without room for a block does.
#[test]
fn a_write_without_memory_for_the_block_list_is_refused() {
    let mut w = world(Arch::Aarch64);
    let _source = w.fs.clone();
    assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "tables of its own");
    w.services.room = Some(1);
    assert_eq!(w.call(64, &[FILE, DATA, 1]).0, -28, "ENOSPC");
    w.services.room = Some(files::FILE_BLOCK + 1000);
    assert_eq!(w.call(64, &[FILE, DATA, 1]).0, 1);
}

/// Finding S30: a cell with a memory limit copies what it inherited within
/// what its limit leaves, whatever others took, and no more; a cell without
/// a limit asks for all.
#[test]
fn a_reserved_cell_copies_within_its_limit_when_the_kernel_is_short() {
    for (limit, works) in [
        (None, false),
        (Some((0, 1024)), true),
        (Some((0, 0)), false),
    ] {
        let mut w = world(Arch::Aarch64);
        let copy = w.fs.clone();
        let _source = core::mem::replace(&mut w.fs, copy);
        w.services.room = Some(0);
        w.frames.metered = limit;
        w.frames.kernel_limit = limit.map_or(u64::MAX, |(_, frames)| frames * FRAME_SIZE);
        let got = w.call(35, &[AT_FDCWD, B, 0x200]).0;
        assert_eq!(got == 0, works, "{limit:?}: {got}");
        assert_eq!(w.services.aside, None);
    }
}

/// So it does in a directory whose few names, or none, do not pay for its
/// copy: the room its limit leaves does. Also once it was copied itself.
#[test]
fn a_reserved_cell_changes_a_small_directory_when_the_kernel_is_short() {
    for name in [&b"/small"[..], b"/empty"] {
        for (limit, works) in [(Some((0, 1024)), true), (Some((0, 0)), false)] {
            let mut w = world(Arch::Aarch64);
            w.fs.mkdir(None, b"/small").unwrap();
            w.fs.put_file(b"/small/a", b"").unwrap();
            w.fs.mkdir(None, b"/empty").unwrap();
            let copy = w.fs.clone();
            let _source = core::mem::replace(&mut w.fs, copy);
            w.poke(A, &[name, b"/new\0"].concat());
            w.services.room = Some(0);
            w.frames.metered = limit;
            w.frames.kernel_limit = limit.map_or(u64::MAX, |(_, frames)| frames * FRAME_SIZE);
            let got = w.call(34, &[AT_FDCWD, A, 0o700]).0;
            assert_eq!(got == 0, works, "{limit:?}: {got}");
            assert_eq!(w.services.aside, None);
        }
    }
    let mut w = world(Arch::Aarch64);
    w.fs.mkdir(None, b"/empty").unwrap();
    let _copy = w.fs.clone();
    w.poke(A, b"/empty/new\0");
    w.services.room = Some(0);
    w.frames.metered = Some((0, 1024));
    assert_eq!(w.call(34, &[AT_FDCWD, A, 0o700]).0, 0, "a source");
}

/// Design D5 of `add-cell-processes`: another process of the crew takes some
/// of what the limit had left as the call looked. All that is to come out of
/// it is counted before any is taken, so the call is refused and changes
/// nothing, also where what stays counted would fit: here a longer block list,
/// whose old one goes as it is copied.
#[test]
fn a_copy_is_refused_what_another_process_took_since_the_look() {
    const LONG: u64 = 4096 * 4096;
    let write = |limit| {
        let mut w = world(Arch::Aarch64);
        w.fs = w.fs.clone();
        assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "tables of its own");
        w.services.room = Some(0);
        w.frames.metered = Some((0, 1024));
        w.frames.kernel_limit = limit;
        let before = (encoded(&w.fs), w.frames.kernel);
        let got = w.call(68, &[FILE, DATA, 1, LONG]).0;
        assert_eq!(w.services.aside, None);
        let same = (encoded(&w.fs), w.frames.kernel) == before;
        (got, same, w.frames.kernel)
    };
    let (got, _, counted) = write(u64::MAX);
    assert_eq!(got, 1);
    assert_eq!(write(counted), (-28, true, write(0).2), "ENOSPC");
    let list = LONG / files::FILE_BLOCK * 8; // a slot for each block, or more
    assert_eq!(write(counted + 4 * list), (1, false, counted));
}

/// The block list of a cell's own long file grows within what its memory
/// limit leaves, whatever others took; without room there, or a limit, the
/// kernel is asked.
#[test]
fn a_reserved_cell_grows_its_file_when_the_kernel_is_short() {
    const LONG: u64 = 4096 * 4096; // a list past the size that is not asked for
    for (limit, works) in [
        (None, false),
        (Some((0, 1024)), true),
        (Some((1024, 1024)), false),
    ] {
        let mut w = world(Arch::Aarch64);
        // As every cell starts: a copy, whose files are its own since.
        w.fs = w.fs.clone();
        assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "tables of its own");
        w.services.room = Some(0);
        w.frames.metered = limit;
        let got = w.call(68, &[FILE, DATA, 1, LONG]).0;
        assert_eq!(got, if works { 1 } else { -28 }, "{limit:?}");
        assert_eq!(w.services.aside, None);
    }
}

/// So does a block list shared with a copy of the cell: what the limit
/// leaves pays for its copy, and counts. At the limit the kernel is asked.
/// Refused, nothing changed, and the cell goes on writing in a file of its
/// own.
#[test]
fn a_reserved_cell_copies_a_shared_list_within_its_limit() {
    for (limit, works) in [((0, 1024), true), ((1024, 1024), false)] {
        let mut w = world(Arch::Aarch64);
        let _source = w.fs.clone();
        let own = w.call(56, &[AT_FDCWD, A, 0o102, 0o600]).0 as u64;
        w.services.room = Some(0);
        w.frames.metered = Some(limit);
        let before = encoded(&w.fs);
        let got = w.call(64, &[FILE, DATA, 1]).0;
        assert_eq!(got, if works { 1 } else { -28 }, "{limit:?}");
        assert_eq!(encoded(&w.fs) == before, !works);
        assert_eq!(w.call(64, &[own, DATA, 100]).0, 100);
        assert_eq!(w.call(68, &[own, DATA, 100, 50]).0, 100);
        assert_eq!(w.services.aside, None);
    }
}

/// What a cell with a memory limit copies while a copy of it holds the old
/// one counts for it, whatever kind it is and however often it forks, and no
/// more once the copy lets go. It is not asked of the kernel, which has no
/// memory here.
#[test]
fn what_a_source_copies_counts_while_its_copy_holds_the_old() {
    let calls: [(&str, u64, [u64; 5], i64); 4] = [
        ("directory", 34, [AT_FDCWD, B, 0o700, 0, 0], -17),
        ("name", 35, [AT_FDCWD, B, 0x200, 0, 0], 0),
        ("list", 68, [FILE, DATA, 1, 0, 0], 1),
        ("pipe", 64, [PIPE_W, DATA, 1, 0, 0], 1),
    ];
    for (what, nr, args, want) in calls {
        let mut w = world(Arch::Aarch64);
        w.frames.metered = Some((0, 1024));
        drop(w.fs.clone());
        assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "tables of its own");
        w.services.room = Some(0);
        let start = w.frames.kernel;
        let copy = w.fs.clone();
        assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0);
        let tables = w.frames.kernel - start;
        assert!(tables >= 1000, "{what}: the tables {tables}");
        assert_eq!(w.call(nr, &args).0, want, "{what}");
        let more = w.frames.kernel as i64 - (start + tables) as i64;
        match what {
            "directory" => assert_eq!(more, 0, "nothing copied"),
            _ => assert!(more >= 100, "{what}: {more}"),
        }
        assert_eq!(w.services.aside, None, "{what}");
        // The copy ends, and the cell comes to its limit.
        drop(copy);
        w.frames.metered = Some((1024, 1024));
        assert!(w.call(222, &[0, 4096, 3, 0x22, u64::MAX, 0]).0 < 0, "full");
        let gone = if what == "name" {
            rhizo_fs::NAME_COST + 1
        } else {
            0
        };
        assert_eq!(w.frames.kernel, start - gone, "{what}: all back");
    }
}

/// A cell without a memory limit is refused the tables it shares with a copy
/// by what it copied with them, not by what it holds (design D3 of
/// `finite-default-limits`), to the frame; one with a limit is not.
#[test]
fn a_copy_of_tables_asks_what_the_cell_copied() {
    let no_limit = Quota::NONE.frames();
    for (limit, more, want) in [(no_limit, 0, 0), (no_limit, 1, -ENOMEM), (1 << 20, 1, 0)] {
        let mut w = world(Arch::Aarch64);
        let source = w.fs.clone();
        let (bytes, _) = w.fs.own_cost();
        w.frames.metered = Some((1 << 19, limit));
        w.frames.copied = 500 + more;
        let copied = 500 + bytes.div_ceil(FRAME_SIZE);
        w.services.most = Some(copied + copied / 2);
        // Close: changes the tables and asks for nothing else.
        assert_eq!(w.call(57, &[FILE]).0, want, "{limit} {more}");
        assert_eq!(w.fs.shares_with(&source), want != 0);
        assert_eq!(w.services.aside, None, "nothing kept");
    }
}

/// Design D3 of `finite-default-limits`: a cell without a memory limit is
/// asked for a block that it copies, by all it copied, and counts it; it is
/// credited for the file data it drops only if no other cell holds it. With
/// a limit, as before.
#[test]
fn shared_file_data_counts_when_copied_and_not_when_dropped() {
    const BLOCK: u64 = files::FILE_BLOCK;
    // The file's list, which copies do not share.
    const LIST: u64 = 5 * rhizo_fs::SLOT_COST;
    for limit in [Quota::NONE.frames(), 1 << 20] {
        let free = limit == Quota::NONE.frames();
        let world = || {
            let mut w = world(Arch::Aarch64);
            w.frames.metered = Some((0, limit));
            w.poke(DATA, b"/f\0");
            w
        };
        // Two blocks of five written, one of them twice.
        let mut w = world();
        let source = w.fs.clone();
        assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "tables of its own");
        w.frames.copied = 0;
        for at in [0, 100, BLOCK] {
            assert_eq!(w.call(68, &[FILE, DATA, 1, at]).0, 1);
        }
        assert_eq!(w.frames.copied, if free { 2 } else { 0 });
        if free {
            w.services.most = Some(3); // two copied, half as much again
            assert_eq!(w.call(68, &[FILE, DATA, 1, 2 * BLOCK]).0, -28, "ENOSPC");
            assert_eq!(w.call(46, &[FILE, 2 * BLOCK + 1]).0, -28, "ENOSPC");
            assert_eq!(w.call(68, &[FILE, DATA, 1, 0]).0, 1, "a block of its own");
            w.services.most = None;
        }
        // Dropped: two of its own, three of the source's.
        w.frames.kernel = 100 * BLOCK;
        assert_eq!(w.call(46, &[FILE, 0]).0, 0, "ftruncate");
        let left = if free { 98 } else { 95 };
        assert_eq!(w.frames.kernel, left * BLOCK - LIST, "{limit}");
        drop(source);

        // A whole record shared: opened with `O_TRUNC`, or its last name and
        // descriptor gone. Alone, all comes back.
        for (alone, unlink) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut w = world();
            let source = w.fs.clone();
            assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "tables of its own");
            let _source = (!alone).then_some(source);
            w.frames.kernel = 100 * BLOCK;
            let named = rhizo_fs::NAME_COST + 1;
            let left = if unlink {
                assert_eq!(w.call(35, &[AT_FDCWD, DATA, 0]).0, 0, "unlinkat");
                assert_eq!(w.call(57, &[FILE]).0, 0, "close");
                100 * BLOCK - named
            } else {
                assert!(w.call(56, &[AT_FDCWD, DATA, 0o1001, 0]).0 > 0);
                100 * BLOCK
            };
            let back = LIST + if free && !alone { 0 } else { 5 * BLOCK };
            // The directory it copied while its source holds the old one.
            let lent = w.fs.lent();
            assert_eq!(lent > 0, !free && !alone && unlink, "{limit} {alone}");
            assert_eq!(
                w.frames.kernel,
                left - back + lent,
                "{limit} {alone} {unlink}"
            );
        }
    }
}

/// A cell with room in its limit counts for more things that others hold than
/// one look takes, and what the others let go of counts no more.
#[test]
fn a_cell_lends_more_than_one_look_takes() {
    const LOOK: usize = 16384;
    let mut w = world(Arch::Aarch64);
    w.frames.metered = Some((0, 1 << 30));
    w.frames.kernel = 0;
    let mut copies = alloc::vec::Vec::new();
    // The first counts its tables whole, and lends nothing.
    for i in 0..LOOK + 3 {
        copies.push(w.fs.clone());
        let before = (w.frames.kernel, w.fs.lent());
        assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "{i}");
        let (kernel, lent) = (w.frames.kernel, w.fs.lent());
        assert!(i == 0 || lent > before.1 && kernel - before.0 == lent - before.1);
    }
    let start = w.frames.kernel - w.fs.lent();
    drop(copies);
    w.frames.metered = Some((1 << 30, 1 << 30)); // short: it looks
    w.services.room = Some(0);
    for _ in 0..2 {
        assert_eq!(w.call(222, &[0, 4096, 3, 0x22, u64::MAX, 0]).0, -ENOMEM);
    }
    assert_eq!((w.frames.kernel, w.fs.lent()), (start, 0), "all back");
}

/// A cell whose limit is full of what it counts for others is refused the
/// next copy while the kernel has no memory, with nothing changed, listed or
/// counted. Another cell is not, and neither is this one once copies are gone.
/// What the kernel has memory for is copied all the same, and counts only as
/// far as the limit has room.
#[test]
fn a_limit_full_of_what_is_lent_refuses_its_cell_alone() {
    const LIMIT: u64 = 64;
    let mut w = world(Arch::Aarch64);
    w.frames.kernel = 0;
    let change = |w: &mut World, limit: u64| {
        w.frames.metered = Some((w.frames.kernel.div_ceil(FRAME_SIZE), limit));
        w.frames.kernel_limit = limit * FRAME_SIZE;
        w.call(25, &[FILE, 2, 0]).0
    };
    w.services.room = Some(0);
    let mut copies = alloc::vec::Vec::new();
    let before = loop {
        copies.push(w.fs.clone());
        let before = (w.frames.kernel, w.fs.lent());
        match change(&mut w, LIMIT) {
            0 => assert!(copies.len() < 10_000, "no end"),
            e => {
                assert_eq!(e, -ENOMEM);
                break before;
            }
        }
        // The first counts its tables whole, and lends nothing.
        if copies.len() > 1 {
            let (kernel, lent) = (w.frames.kernel, w.fs.lent());
            assert_eq!(kernel - before.0, lent - before.1, "counted");
        }
    };
    assert!(
        before.1 > LIMIT * FRAME_SIZE / 2,
        "full of them: {before:?}"
    );
    assert_eq!((w.frames.kernel, w.fs.lent()), before, "nothing counted");
    let last = copies.pop().expect("one was refused");
    assert!(w.fs.shares_with(&last), "nothing changed");
    let lender = core::mem::replace(&mut w.fs, last);
    assert_eq!(change(&mut w, 2 * LIMIT), 0, "its copy");
    w.frames.kernel = before.0;
    let copy = core::mem::replace(&mut w.fs, lender);
    copies.drain(1..32); // a few frames of them
    copies.push(w.fs.clone());
    // The limit here is told what this call credits only at the next.
    assert_eq!(change(&mut w, LIMIT), -ENOMEM);
    assert!(w.frames.kernel < before.0, "credited");
    assert_eq!(change(&mut w, LIMIT), 0, "some are gone");

    w.services.room = None;
    for _ in 0..100 {
        copies.push(w.fs.clone());
        assert_eq!(change(&mut w, LIMIT), 0, "the kernel has memory");
    }
    assert!(w.fs.lent() <= LIMIT * FRAME_SIZE);
    drop((copies, copy));
}

/// The other side: a cell without a limit whose files others hold in part
/// writes, maps and cuts a file of its own 100 times, and holds no more for
/// it: a mapping, and the page kept for it, are no other holder.
#[test]
fn data_mapped_and_dropped_comes_back() {
    let mut w = world(Arch::Aarch64);
    let _source = w.fs.clone();
    w.frames.metered = Some((0, Quota::NONE.frames()));
    let own = w.call(56, &[AT_FDCWD, A, 0o102, 0o600]).0 as u64;
    let start = w.frames.kernel;
    for _ in 0..100 {
        assert_eq!(w.call(68, &[own, DATA, 100, 0]).0, 100);
        let p = w.call(222, &[0, 4096, 1, 2, own, 0]).0;
        assert!(p > 0, "mmap: {p}");
        assert_eq!(w.call(46, &[own, 0]).0, 0);
        assert_eq!(w.call(215, &[p as u64, 4096]).0, 0, "munmap");
        assert_eq!(w.frames.kernel, start);
    }
}

/// `bind` makes a name: refused, nothing is left of it.
#[test]
fn bind_on_a_shared_directory_is_refused_and_then_works() {
    let mut w = world(Arch::Aarch64);
    let s = w.call(198, &[1, 1, 0]).0 as u64;
    let _source = w.fs.clone();
    w.poke(DATA, b"\x01\0/d/sock\0");
    assert_eq!(w.call(25, &[FILE, 2, 0]).0, 0, "tables of its own");
    let before = encoded(&w.fs);
    w.services.room = Some(1000);
    assert_eq!(w.call(200, &[s, DATA, 10]).0, -ENOMEM);
    assert_eq!(encoded(&w.fs), before);
    w.services.room = None;
    assert_eq!(w.call(200, &[s, DATA, 10]).0, 0);
}

/// A copy past its memory limit is refused the names it inherited, and
/// counts them once: making copies of copies does not make it count more.
#[test]
fn inherited_names_count_against_the_limit_once() {
    let mut w = world(Arch::Aarch64);
    let all = w.fs.charged();
    w.fs = w.fs.clone();
    let (_, tables) = w.fs.own_cost();
    w.frames.kernel_limit = tables - 1;
    assert_eq!(w.call(35, &[AT_FDCWD, B, 0x200]).0, -ENOMEM);
    assert_eq!(w.frames.kernel, 0, "a refusal counts nothing");
    w.frames.kernel_limit = tables + 1000;
    assert_eq!(w.call(35, &[AT_FDCWD, B, 0x200]).0, -ENOMEM);
    assert_eq!(w.frames.kernel, tables, "nor one of the names");
    w.frames.kernel_limit = u64::MAX;
    assert_eq!(w.call(35, &[AT_FDCWD, B, 0x200]).0, 0);
    let counted = w.frames.kernel - tables;
    assert!(counted > 0 && counted < all, "{counted} of {all}");
    for i in 0..20 {
        let copy = w.fs.clone();
        assert_eq!(w.call(34, &[AT_FDCWD, A, 0]).0, 0, "round {i}");
        drop(copy);
        assert_eq!(w.call(35, &[AT_FDCWD, A, 0x200]).0, 0, "round {i}");
        assert!(w.frames.kernel <= w.fs.charged() + tables, "round {i}");
    }
}

/// A copy counts the block whose end a truncation clears, as one it writes:
/// without the room it is refused, and the file is as before.
#[test]
fn a_truncation_counts_the_block_it_changes() {
    let mut w = world(Arch::X86_64);
    let _source = w.fs.clone();
    w.fs = w.fs.clone();
    let tables = w.fs.own_cost().1;
    let was = encoded(&w.fs);
    let truncate = |w: &mut World| w.call(77, &[FILE, 10_000]).0;
    w.frames.kernel_limit = tables + 1000;
    assert_eq!(truncate(&mut w), -28, "ENOSPC");
    assert_eq!(encoded(&w.fs), was);
    let before = w.frames.kernel;
    w.frames.kernel_limit = u64::MAX;
    assert_eq!(truncate(&mut w), 0);
    assert_eq!(w.frames.kernel, before + rhizo_fs::BLOCK_COST);
    assert_eq!(truncate(&mut w), 0);
    assert_eq!(w.frames.kernel, before + rhizo_fs::BLOCK_COST, "once");
}
