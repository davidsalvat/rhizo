//! What decoding a cell's files takes in memory, measured, against what
//! [`Fs::decode_room`] says: the kernel refuses a file by that number, and
//! an allocation it has no room for ends it. And what a copy of a directory
//! takes, and a volume that grows.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use rhizo_fs::store::Growth;
use rhizo_fs::store::format::{CACHE_MIN, Entry, Shape, TABLE};
use rhizo_fs::{
    BLOCK, DATA_MAX, EpollOp, Error, FD_MAX, Fs, INODES_MAX, Kept, Lock, OpenFlags, Place, Result,
    Tables, Tree,
};

/// Counts the bytes this thread holds, and the most it held.
struct Counting;

thread_local! {
    static HELD: Cell<(i64, i64)> = const { Cell::new((0, 0)) };
    /// Bytes this thread may hold; past them it gets no memory.
    static MOST: Cell<i64> = const { Cell::new(i64::MAX) };
}

fn count(bytes: i64) {
    _ = HELD.try_with(|h| {
        let now = h.get().0 + bytes;
        h.set((now, h.get().1.max(now)));
    });
}

// SAFETY: every call goes to the system allocator unchanged; counting
// allocates nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let left = MOST.get().saturating_sub(HELD.get().0);
        if layout.size() as i64 > left {
            return std::ptr::null_mut();
        }
        count(layout.size() as i64);
        // SAFETY: the caller's contract is the system allocator's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count(-(layout.size() as i64));
        // SAFETY: `ptr` came from `alloc` above, with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static HEAP: Counting = Counting;

/// Decodes `bytes`, checks that it took no more than
/// [`Fs::decode_room`] says, and gives whether it was accepted.
#[track_caller]
fn fits(what: &str, bytes: &[u8]) -> bool {
    let start = HELD.get().0;
    HELD.set((start, start));
    let room = Fs::decode_room(bytes);
    assert_eq!(HELD.get(), (start, start), "the walk allocates nothing");
    let accepted = Fs::decode(bytes).is_ok();
    let took = (HELD.get().1 - start) as u64;
    assert!(
        took <= room,
        "{what}: {took} bytes for {} encoded, {room} counted",
        bytes.len()
    );
    accepted
}

fn word(b: &mut Vec<u8>, v: usize) {
    b.extend_from_slice(&(v as u32).to_le_bytes());
}

/// An encoding of `slots` inodes, which `inodes` holds, and nothing open.
fn table(slots: usize, inodes: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    word(&mut b, 0); // working directory
    word(&mut b, slots);
    b.extend_from_slice(inodes);
    b.extend_from_slice(&[0; 12]); // descriptions, descriptors, objects
    b.extend_from_slice(&[0xff; 4]); // no input
    b
}

/// A directory with one name, holding `names`, each with its inode.
fn dir(parent: usize, names: &[(String, usize)]) -> Vec<u8> {
    let mut b = vec![1, 0, 1, 0, 0, 0];
    word(&mut b, parent);
    word(&mut b, names.len());
    for (name, ino) in names {
        b.extend_from_slice(&(name.len() as u16).to_le_bytes());
        b.extend_from_slice(name.as_bytes());
        word(&mut b, *ino);
    }
    b
}

/// An empty file with one name.
const FILE: [u8; 18] = [1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// A free slot of the inode table is one byte in the file and 8 in memory.
#[test]
fn free_slots_are_counted() {
    let free = 1 << 20;
    let inodes = [dir(0, &[]), vec![0; free]].concat();
    assert!(fits("free slots", &table(1 + free, &inodes)));
    // Lost at the end: the list is made before that is seen.
    let bytes = table(1 + free, &inodes);
    assert!(!fits("cut", &bytes[..bytes.len() - 17]));
}

/// A short name is 7 bytes or a few more in the file, and an entry of a
/// tree and an allocation of its own in memory, in one directory or in
/// many; also when two name one inode, which is refused after.
#[test]
fn names_are_counted() {
    let n = 50_000;
    let name = |i: usize| format!("{i:x}");
    let files: Vec<_> = (1..=n).map(|i| (name(i), i)).collect();
    let inodes = [dir(0, &files), FILE.repeat(n)].concat();
    assert!(fits("files in one directory", &table(1 + n, &inodes)));
    let same: Vec<_> = (1..=n).map(|i| (name(i), 1)).collect();
    let inodes = [dir(0, &same), FILE.to_vec()].concat();
    assert!(!fits("names of one file", &table(2, &inodes)));
    // Each directory in the one before: a tree of names for each.
    let deep: Vec<u8> = (0..n)
        .flat_map(|i| dir(i.saturating_sub(1), &[("d".into(), i + 1)]))
        .chain(dir(n - 1, &[]))
        .collect();
    assert!(fits("directories", &table(1 + n, &deep)));
}

/// A copy of a cell that removes one of the most and longest names there
/// are takes memory for the entries, not for the names it shares.
#[test]
fn a_copied_directory_shares_its_names() {
    let mut fs = Fs::new();
    let name = |i: usize| format!("/{i:0>255}").into_bytes();
    for i in 1..INODES_MAX {
        fs.put_file(&name(i), b"").unwrap();
    }
    let mut copy = fs.clone();
    let start = HELD.get().0;
    HELD.set((start, start));
    copy.own();
    let refused = copy.unlink(None, &name(1), false);
    assert_eq!(refused, Err(Error::NoMemory));
    copy.grant();
    copy.unlink(None, &name(1), false).unwrap();
    copy.end_grant();
    let took = HELD.get().1 - start;
    assert!(took < 64 * INODES_MAX as i64, "{took} bytes");
}

/// What a change to a shared directory asks for covers what its copy takes,
/// and is near it, however full the nodes of its tree are: near the end of
/// memory nothing that fits is refused.
#[test]
fn a_directorys_copy_asks_for_what_it_takes() {
    const NAMES: usize = 4000;
    let name = |i: usize| format!("/{i:0>255}").into_bytes();
    let up: Vec<usize> = (0..NAMES).collect();
    let down: Vec<usize> = (0..NAMES).rev().collect();
    let mixed: Vec<usize> = (0..NAMES).map(|i| i * 1601 % NAMES).collect();
    for (order, names) in [("up", up), ("down", down), ("mixed", mixed)] {
        for kept in [1, 2, 3, 8, 64, NAMES] {
            let mut fs = Fs::new();
            for &i in &names {
                fs.put_file(&name(i), b"").unwrap();
            }
            for i in (0..NAMES).filter(|i| i % kept != 0) {
                fs.unlink(None, &name(i), false).unwrap();
            }
            let mut copy = fs.clone();
            copy.own();
            let refused = copy.unlink(None, &name(0), false);
            assert_eq!(refused, Err(Error::NoMemory));
            let asked = copy.copies().bytes as i64;
            copy.grant();
            let (took, _) = takes(|| copy.unlink(None, &name(0), false).unwrap());
            let what = format!("{order}, 1 of {kept}: {took} of {asked}");
            assert!(took <= asked, "{what}");
            assert!(2 * asked <= 5 * took + 2048, "{what}");
        }
    }
}

/// A volume's lock, under which nothing asks for memory.
struct Locked(std::sync::Mutex<Tree>);

fn locked(tree: Tree) -> Box<dyn Lock> {
    Box::new(Locked(tree.into()))
}

impl Lock for Locked {
    fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
        f(self.0.try_lock().expect("never locked twice").tables());
    }
    fn tree(&self, f: &mut dyn FnMut(&mut Tree)) -> bool {
        f(&mut self.0.try_lock().expect("never locked twice"));
        true
    }
    fn copy(&self) -> Option<Box<dyn Lock>> {
        Some(locked(self.0.try_lock().ok()?.copy()))
    }
}

/// What `f` takes at most, and leaves held.
fn takes(f: impl FnOnce()) -> (i64, i64) {
    let start = HELD.get().0;
    HELD.set((start, start));
    f();
    (HELD.get().1 - start, HELD.get().0 - start)
}

/// What a change to an inherited directory asks for covers what the change
/// takes, from an empty directory up, whatever its names. And a cell with a
/// memory limit asks the machine for none of it: its names count for it, and
/// so does what a few names do not pay for, less than 1.2 KB with its place in
/// the list of what is lent, while others hold the old directory.
#[test]
fn a_small_directorys_copy_is_paid_by_the_cell() {
    const MARGIN: u64 = 1100 + 64;
    type Change<'a> = (&'a str, &'a dyn Fn(&mut Fs) -> Result<()>);
    for len in [1, 20, 200] {
        let name = |i: usize| format!("/d/{i:x<len$}").into_bytes();
        for made in (0..=40).chain([100, 1000]) {
            for left in [made, made / 2, 1.min(made)] {
                let mut source = Fs::new();
                source.mkdir(None, b"/d").unwrap();
                for i in 0..made {
                    source.put_file(&name(i), b"").unwrap();
                }
                for i in left..made {
                    source.unlink(None, &name(i), false).unwrap();
                }
                let changes: [Change<'_>; 3] = [
                    ("create", &|fs| fs.write_file(&name(made), b"")),
                    ("mkdir", &|fs| fs.mkdir(None, &name(made))),
                    ("unlink", &|fs| fs.unlink(None, &name(0), false)),
                ];
                for (what, change) in &changes[..if left > 0 { 3 } else { 2 }] {
                    let mut copy = source.clone();
                    copy.own();
                    let before = copy.charged();
                    let what = format!("{what}, {left} of {made} names of {len}");
                    assert_eq!(change(&mut copy), Err(Error::NoMemory), "{what}");
                    let asked = copy.copies();
                    assert_eq!(asked.bytes.saturating_sub(asked.names + asked.lent), 0);
                    assert!(asked.lent <= MARGIN, "{what}: {asked:?}");
                    copy.grant();
                    let (took, _) = takes(|| change(&mut copy).unwrap());
                    let new = copy.charged().saturating_sub(before);
                    let paid = (asked.bytes + new) as i64;
                    assert!(took <= paid, "{what}: {took} of {paid}");
                }
            }
        }
    }
}

/// What a cell with a memory limit counts covers what its changes take while
/// a copy of it holds what it had: a thousand directories, a long file, its
/// tables. It counts no more once the copy is gone, and a change that then
/// fails counts nothing.
#[test]
fn what_a_cell_lends_covers_what_it_took() {
    const DIRS: usize = 1000;
    let mut fs = Fs::new();
    for i in 0..DIRS {
        fs.mkdir(None, format!("/{i}").as_bytes()).unwrap();
    }
    fs.put_file(b"/long", &vec![1; 1000 * BLOCK]).unwrap();
    let mut lent = 0;
    let (_, took) = takes(|| {
        let copy = fs.clone();
        fs.own_lent(fs.own_copies().lent);
        for i in 0..=DIRS {
            let dir = if i < DIRS {
                format!("/{i}")
            } else {
                String::new()
            };
            let change = |fs: &mut Fs| fs.unlink(None, format!("{dir}/none").as_bytes(), false);
            let add = |fs: &mut Fs| match i {
                DIRS => fs.unlink(None, b"/long", false),
                _ => fs.write_file(format!("/{i}/x").as_bytes(), b""),
            };
            assert!(change(&mut fs).is_err(), "{i}");
            assert_eq!(add(&mut fs), Err(Error::NoMemory), "{i}");
            let asked = fs.copies();
            assert_eq!(asked.names, 0, "a source's names count already");
            let before = fs.lent();
            for op in [&change as &dyn Fn(&mut Fs) -> Result<()>, &add] {
                fs.grant();
                fs.lend(asked.lent);
                let done = op(&mut fs);
                fs.end_grant();
                let back = fs.end_lend();
                let now = fs.lent() - before;
                assert_eq!(now + back, asked.lent, "{i}");
                assert_eq!(now > 0, done.is_ok(), "{i}");
            }
        }
        lent = fs.lent() as i64;
        assert_eq!(fs.lent_back(), 0, "the copy holds all of it");
        std::mem::forget(copy);
    });
    let names = DIRS as i64 * 257;
    assert!(took <= lent + names, "{took} of {lent} and {names}");
    assert!(lent <= 3 * took, "{lent} for {took}");
}

/// What a cell copied while others held it, and still points to, moves when
/// the other changes it, though nobody else reads it: the tables, a long
/// file, a pipe, and a thousand directories, all or some of whose names it
/// counted before. They ask for no less than they then take, and only once.
#[test]
fn what_a_lender_points_to_is_asked_for_too() {
    const DIRS: usize = 1000;
    type Change<'a> = &'a dyn Fn(&mut Fs, usize) -> Result<()>;
    let add: Change<'_> = &|fs, i| match i {
        DIRS => fs.write(3, b"x", Some(0)).map(drop),
        i if i > DIRS => fs.write_pipe(5, b"x").map(drop),
        _ => fs.write_file(format!("/{i}/x").as_bytes(), b""),
    };
    let write = OpenFlags {
        write: true,
        ..OpenFlags::default()
    };
    let truncate = OpenFlags {
        truncate: true,
        ..write
    };
    let empty: Change<'_> = &|fs, i| match i {
        DIRS => fs.open(None, b"/long", truncate, 1).map(drop),
        i if i > DIRS => fs.read_pipe(4, 1, &mut |_| true).map(drop),
        _ => fs.unlink(None, format!("/{i}/y").as_bytes(), false),
    };
    for change in [add, empty] {
        let mut source = Fs::new();
        for i in 0..DIRS {
            source.mkdir(None, format!("/{i}").as_bytes()).unwrap();
            let y = format!("/{i}/y");
            source.write_file(y.as_bytes(), b"").unwrap();
        }
        source.put_file(b"/long", &vec![1; 1000 * BLOCK]).unwrap();
        source.open(None, b"/long", write, 1).unwrap();
        source.pipe(false, false).unwrap();
        source.write_pipe(5, b"y").unwrap();
        let mut copy = source.clone();
        source.own_lent(source.own_copies().lent);
        // Each once, and what they took beyond what was asked and counted:
        // the cell's own lists as they grow, which nobody shares.
        const LISTS: i64 = 40 << 10;
        let all = |fs: &mut Fs, alone: bool| {
            let mut paid = 0;
            let (_, took) = takes(|| {
                for i in 0..DIRS + 2 {
                    let before = fs.charged();
                    if change(fs, i) == Err(Error::NoMemory) {
                        let asked = fs.copies();
                        assert!(asked.bytes <= asked.names + asked.list + asked.lent);
                        assert!(!alone || asked.lent == 0, "{i}: nobody else reads it");
                        fs.grant();
                        fs.lend(asked.lent);
                        change(fs, i).unwrap();
                        fs.end_grant();
                        let _ = fs.end_lend();
                        paid += asked.bytes;
                    }
                    paid += fs.charged().saturating_sub(before);
                }
            });
            assert!(took <= paid as i64 + LISTS, "{took} of {paid}");
        };
        all(&mut source, false);
        let asked = copy.own_copies();
        let (took, _) = takes(|| copy.own_lent(asked.lent));
        assert!(asked.lent == 0 && took as u64 <= asked.bytes, "{took}");
        all(&mut copy, true);
        // Its own from now on: at most names are left to count.
        let (_, took) = takes(|| {
            for i in 0..DIRS + 2 {
                if change(&mut copy, i) == Err(Error::NoMemory) {
                    let asked = copy.copies();
                    assert_eq!(asked.bytes, 0, "{i}: {asked:?}");
                }
            }
        });
        assert!(took <= LISTS, "{took}");
    }
}

/// How many of the things others hold one look takes.
const LOOK: usize = 16384;

/// A cell with a file that copied its tables `times` times, each time with
/// one more copy that holds the old ones.
fn lender(times: usize) -> (Fs, Vec<Fs>) {
    let mut fs = Fs::new();
    fs.put_file(b"/f", b"x").unwrap();
    fs.own();
    let mut copies = Vec::new();
    for _ in 0..times {
        copies.push(fs.clone());
        fs.own_lent(fs.own_copies().lent);
    }
    (fs, copies)
}

/// Of three looks' worth, only what a look reaches last is let go of: it is
/// all back three looks later, from wherever the first of them starts, and
/// nothing else is.
#[test]
fn what_is_let_go_of_is_found_in_as_many_looks() {
    for looked in 0..3 {
        let (mut fs, mut copies) = lender(3 * LOOK);
        let one = fs.lent() / copies.len() as u64;
        for _ in 0..looked {
            assert_eq!(fs.lent_back(), 0, "all are held");
        }
        // The next looks take those from `looked` on, and these last.
        let last = (looked + 2) % 3 * LOOK;
        copies.drain(last..last + LOOK);
        let back: Vec<u64> = (0..3).map(|_| fs.lent_back()).collect();
        assert_eq!(back, [0, 0, LOOK as u64 * one], "{looked}");
        assert_eq!(fs.lent(), 2 * LOOK as u64 * one);
    }
}

/// The list of what a cell lends takes no more than is counted for it, at
/// any time, as it grows and once it shrank, but for two pages as its first
/// part grows.
#[test]
fn the_list_of_what_is_lent_is_paid_for() {
    const GROWS: i64 = 2 * BLOCK as i64;
    let mut fs = Fs::new();
    fs.own();
    let mut copies = Vec::with_capacity(5000);
    let start = HELD.get().0;
    HELD.set((start, start));
    for i in 0..5000 {
        copies.push(fs.clone());
        fs.own_lent(fs.own_copies().lent);
        let most = HELD.get().1 - start;
        assert!(
            most <= fs.lent() as i64 + GROWS,
            "{i}: {most} of {}",
            fs.lent()
        );
    }
    let lent = fs.lent();
    copies.truncate(2500);
    assert_eq!(fs.lent_back(), lent / 2);
    let now = HELD.get().0 - start;
    assert!(now <= fs.lent() as i64 + GROWS, "{now} of {}", fs.lent());
}

/// A volume's lock is let go between what a change asks for and its next
/// try: the tables it asked for may be nobody else's by then. Their memory
/// does not pay for a directory other copies still hold, which it asks for.
#[test]
fn memory_asked_for_tables_pays_for_nothing_else() {
    let mut owner = Fs::new();
    owner.mkdir(None, b"/work").unwrap();
    for i in 0..4000 {
        let name = format!("/work/{i:0>200}");
        owner.put_file(name.as_bytes(), b"").unwrap();
    }
    let volume = owner.share(b"/work", |t| locked(Tree::new(t))).unwrap();
    let mut source = owner.clone();
    let mut last = None;
    drop(owner.keep_own(&volume, &mut last).unwrap());
    drop(source.keep_own(&volume, &mut last).unwrap());
    drop((last, volume, owner));

    let mut copies: Vec<Fs> = (0..3).map(|_| source.clone()).collect();
    drop(source);
    for fs in &mut copies {
        fs.own();
    }
    // The first has tables of its own, and still shares the directory.
    let change = |fs: &mut Fs| fs.unlink(None, b"/work/none", false);
    assert_eq!(change(&mut copies[0]), Err(Error::NoMemory));
    copies[0].grant();
    let _ = copies[0].chdir(b"/work");
    copies[0].end_grant();

    let mkdir = |fs: &mut Fs| fs.mkdir(None, b"/work/dir");
    assert_eq!(mkdir(&mut copies[1]), Err(Error::NoMemory));
    let tables = copies[1].copies().bytes;
    copies.truncate(2); // the tables are nobody else's now
    copies[1].grant();
    let mut done = Ok(());
    let (most, _) = takes(|| done = mkdir(&mut copies[1]));
    assert_eq!(done, Err(Error::NoMemory), "took {most} of {tables}");
    assert!(copies[1].copies().bytes > tables, "the directory");
    copies[1].end_grant();
    copies[1].grant();
    assert_eq!(mkdir(&mut copies[1]), Ok(()));
}

/// Copies of a cell with a volume of its own share its tree as they share
/// the cell's tables: reading it copies nothing, a change says what it
/// copies before it takes it, and neither a close nor the end of a copy
/// takes any memory.
#[test]
fn a_kept_volume_is_asked_for() {
    let mut owner = Fs::new();
    owner.mkdir(None, b"/work").unwrap();
    for i in 0..2000 {
        owner
            .put_file(format!("/work/{i:0>200}").as_bytes(), b"text")
            .unwrap();
    }
    let volume = owner.share(b"/work", |t| locked(Tree::new(t))).unwrap();
    let path = format!("/work/{:0>200}", 7).into_bytes();
    let read = OpenFlags {
        read: true,
        ..Default::default()
    };
    let fd = owner.open(None, &path, read, 0).unwrap();
    let mut source = owner.clone();
    let mut last = None;
    drop(owner.keep_own(&volume, &mut last).unwrap());
    drop(source.keep_own(&volume, &mut last).unwrap());
    drop((last, volume, owner));

    let mut copies: Vec<Fs> = (0..8).map(|_| source.clone()).collect();
    for fs in &mut copies {
        fs.own();
    }
    let small = 4 << 10;
    let (most, left) = takes(|| {
        for fs in &mut copies {
            assert!(fs.charged() > 2000 * 256);
            assert_eq!(fs.stat(None, &path).unwrap().size, 4);
            assert_eq!(fs.read(fd, &mut [0; 8], Some(0)), Ok(4));
            assert!(fs.fstat(fd).unwrap().is_some());
        }
    });
    assert!(
        most < small && left == 0,
        "reading took {most}, left {left}"
    );

    let new = OpenFlags {
        write: true,
        create: true,
        ..Default::default()
    };
    type Change<'a> = &'a dyn Fn(&mut Fs) -> Result<()>;
    let changes: [(&str, Change<'_>); 7] = [
        ("open", &|fs| fs.open(None, &path, read, 0).map(drop)),
        ("create", &|fs| {
            fs.open(None, b"/work/new", new, 1).map(drop)
        }),
        ("mkdir", &|fs| fs.mkdir(None, b"/work/dir")),
        ("unlink", &|fs| fs.unlink(None, &path, false)),
        ("rename", &|fs| fs.rename(None, &path, None, b"/work/moved")),
        ("chdir", &|fs| fs.chdir(b"/work")),
        ("host's write", &|fs| fs.write_file(b"/work/new", b"new")),
    ];
    for ((what, change), fs) in changes.iter().zip(&mut copies) {
        let mut asked = 0;
        let mut asks = 0;
        loop {
            let mut done = Ok(());
            let (most, left) = takes(|| done = change(fs));
            fs.end_grant();
            assert!(most < small + asked, "{what}: {most} of {asked}");
            match done {
                Err(Error::NoMemory) => asks += 1,
                done => {
                    assert_eq!(done, Ok(()), "{what}");
                    break;
                }
            }
            assert!(asks < 3, "{what} asks on");
            assert!(left <= asked, "{what}: left {left}");
            asked = fs.copies().bytes as i64;
            assert!(asked > 0, "{what}");
            fs.grant();
        }
        assert!(asks > 0, "{what} did not ask");
    }
    let (most, _) = takes(|| {
        copies[7].close(fd).unwrap();
        drop(copies);
    });
    assert!(most < small, "ending took {most}");
}

/// Files' blocks and holes.
#[test]
fn blocks_are_counted() {
    let mut fs = Fs::new();
    fs.put_file(b"/full", &[7; 512 * BLOCK]).unwrap();
    let create = OpenFlags {
        write: true,
        create: true,
        ..Default::default()
    };
    let fd = fs.open(None, b"/holes", create, 1).unwrap();
    fs.write(fd, b"x", Some(DATA_MAX - 1)).unwrap();
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    assert!(fits("blocks and holes", &bytes));
}

/// What follows the inodes: descriptors, pipes full and empty, counters,
/// and `epoll` lists, which hold each descriptor once at most.
#[test]
fn descriptors_are_counted() {
    let mut fs = Fs::new();
    let epoll = fs.epoll_create(false).unwrap();
    while let Ok(fd) = fs.eventfd(0, false, false, false) {
        fs.epoll_ctl(epoll, EpollOp::Add, fd, 1, 0).unwrap();
    }
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    assert!(fits("counters", &bytes));
    let mut fs = Fs::new();
    while let Ok((_, fd)) = fs.pipe(false, false) {
        fs.write_pipe(fd, &[7; 5000]).unwrap();
    }
    bytes.clear();
    fs.encode(&mut bytes);
    assert!(fits("pipes", &bytes));
    // An `epoll` list longer than a cell's descriptors.
    let n = 1 << 16;
    let mut bytes = table(1, &dir(0, &[]));
    bytes.truncate(bytes.len() - 8); // objects and input
    word(&mut bytes, 1);
    bytes.extend_from_slice(&[1, 2]);
    word(&mut bytes, n);
    bytes.resize(bytes.len() + 16 * n + 4, 0xff);
    const { assert!(FD_MAX < 1 << 16) };
    assert!(!fits("interests", &bytes));
}

/// Spec `volumes`, "No memory for it": without memory for both bitmaps of a
/// volume's new size there is nothing to grow it with, and what was taken is
/// back.
#[test]
fn a_growth_without_memory_takes_none() {
    let shape = Shape {
        blocks: 10 << 18, // 10 GiB
        files: 1000,
        cache: CACHE_MIN,
    };
    let entry = Entry {
        name: b"data".to_vec(),
        id: [1; 16],
        start: TABLE as u64,
        shape,
        room: shape,
    };
    let bitmap = i64::from(shape.data().div_ceil(64)) * 8;
    let start = HELD.get().0;
    for (left, enough) in [
        (0, false),
        (bitmap, false),
        (2 * bitmap - 1, false),
        (2 * bitmap, true),
    ] {
        MOST.set(start + left);
        let growth = Growth::new(&entry);
        MOST.set(i64::MAX);
        assert_eq!(growth.is_some(), enough, "{left} bytes left");
        assert_eq!(HELD.get().0 - start, if enough { left } else { 0 });
        drop(growth);
        assert_eq!(HELD.get().0, start);
    }
}

/// Files with as many entries of `/run/rhizo` as they can have.
#[test]
fn as_many_entries_as_there_can_be_fit() {
    let subs: [fn(&[u8]) -> Place<'_>; 3] =
        [|l| Place::Cell(l), |l| Place::Chan(l), |l| Place::Accel(l)];
    for sub in subs {
        let mut fs = Fs::new();
        let mut entries = 0u32;
        let full = loop {
            let label = entries.to_string();
            let place = sub(label.as_bytes());
            let (had, cost) = (fs.names(), fs.rhizo_put_cost(place));
            match fs.unasked(|t| t.rhizo_put(place, Kept::Grant(entries))) {
                Ok(()) if entries > 0 => assert_eq!(fs.names() - had, cost, "what it said"),
                Ok(()) => {} // with it `/run/rhizo`
                Err(e) => break e,
            }
            entries += 1;
        };
        assert_eq!(full, Error::NoSpace);
        assert!(entries as usize > INODES_MAX - 16, "{entries} entries");
        let mut bytes = Vec::new();
        fs.encode(&mut bytes);
        assert!(fits("entries", &bytes), "accepted");
    }
}

/// A resumed cell's files decode, and a directory of theirs with links that
/// may be another cell's becomes a volume again, in the memory counted for
/// decoding: many small directories, or one of everything.
#[test]
fn a_marked_directory_is_paid_for() {
    for dirs in [1, 1000] {
        let mut fs = Fs::new();
        fs.mkdir(None, b"/w").unwrap();
        let volume = fs.share(b"/w", |t| locked(Tree::new(t))).unwrap();
        let mut other = Fs::new();
        other.mount_live(b"/v", &volume, true).unwrap();
        for d in 0..dirs {
            other.mkdir(None, format!("/v/{d}").as_bytes()).unwrap();
        }
        for i in 0..INODES_MAX - dirs - 10 {
            let at = format!("/v/{}/{i}", i % dirs);
            other.symlink(b"/x", None, at.as_bytes()).unwrap();
        }
        let mut bytes = Vec::new();
        fs.encode(&mut bytes);
        let room = Fs::decode_room(&bytes) as i64;
        let mut back = None;
        let (took, _) = takes(|| {
            let mut fs = Fs::decode_trusted(&bytes).unwrap();
            fs.forget_detached(|t| locked(Tree::new(t)));
            back = Some(fs);
        });
        assert!(took <= room, "{dirs}: {took} of {room}");
        let through = back.unwrap().stat(None, b"/w/0/0");
        assert_eq!(through.err(), Some(Error::CrossDevice));
    }
}
