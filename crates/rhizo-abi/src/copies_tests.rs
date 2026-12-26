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
    let calls: [(&str, u64, &[u64], i64); 14] = [
        ("openat", 56, &[AT_FDCWD, A, 0o102], 9),
        ("mkdirat", 34, &[AT_FDCWD, A, 0], 0),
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
            "openat" | "mkdirat" | "renameat2" | "write to a pipe" => (1000, -ENOMEM),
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
    let calls: [(&str, u64, &[u64], i64); 8] = [
        ("openat", 56, &[AT_FDCWD, A, 0o102], 9),
        ("mkdirat", 34, &[AT_FDCWD, A, 0], 0),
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
    w.services.room = Some(1000);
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

/// The other side: a block list shared with a copy of the cell is asked of
/// the kernel, whatever the limit leaves. Refused, nothing changed, and the
/// cell goes on writing in a file of its own.
#[test]
fn a_reserved_cell_asks_the_kernel_for_a_shared_list() {
    let mut w = world(Arch::Aarch64);
    let _source = w.fs.clone();
    let own = w.call(56, &[AT_FDCWD, A, 0o102, 0o600]).0 as u64;
    w.services.room = Some(0);
    w.frames.metered = Some((0, 1024));
    let before = encoded(&w.fs);
    assert_eq!(w.call(64, &[FILE, DATA, 1]).0, -28, "ENOSPC");
    assert_eq!(encoded(&w.fs), before);
    assert_eq!(w.call(64, &[own, DATA, 100]).0, 100);
    assert_eq!(w.call(68, &[own, DATA, 100, 50]).0, 100);
    assert_eq!(w.services.aside, None);
}

/// A cell without a memory limit is refused the tables it shares with a copy
/// by what it would hold with their names (design D2 of
/// `finite-default-limits`), to the frame; one with a limit is not.
#[test]
fn a_copy_of_tables_asks_what_the_cell_would_hold() {
    let no_limit = Quota::NONE.frames();
    for (limit, more, want) in [(no_limit, 0, 0), (no_limit, 1, -ENOMEM), (1 << 20, 1, 0)] {
        let mut w = world(Arch::Aarch64);
        let source = w.fs.clone();
        let (_, names) = w.fs.own_cost();
        let used = 500;
        w.frames.metered = Some((used + more, limit));
        w.services.most = Some(used + names.div_ceil(FRAME_SIZE));
        // Close: changes the tables and asks for nothing else.
        assert_eq!(w.call(57, &[FILE]).0, want, "{limit} {more}");
        assert_eq!(w.fs.shares_with(&source), want != 0);
        assert_eq!(w.services.aside, None, "nothing kept");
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
