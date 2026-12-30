//! Tests of the copies of what forks share (module `copies`): each is asked
//! for before anything changes, and inherited names are counted once.

use super::*;
use proptest::prelude::*;

const RW: OpenFlags = OpenFlags {
    read: true,
    write: true,
    create: true,
    exclusive: false,
    truncate: false,
    append: false,
    directory: false,
    nofollow: false,
};

fn encoded(fs: &Fs) -> Vec<u8> {
    let mut out = Vec::new();
    fs.encode(&mut out);
    out
}

/// Bytes of an inode a copy of it takes: a directory's entries, whose names
/// are shared, or a file's block list.
fn weight(inode: &Inode) -> u64 {
    match &inode.node {
        Node::Dir { entries, .. } => view::copy_of(entries),
        Node::File(f) => (f.blocks.len() * size_of::<Option<Shared>>()) as u64,
        _ => 0,
    }
}

/// What a cell does, on paths of a small tree and descriptors it opened,
/// and what the host does to its files.
#[derive(Debug, Clone)]
enum Op {
    Mkdir(u8),
    Remove(u8, bool),
    Rename(u8, u8),
    Open(u8, bool),
    Write(u8, u16),
    Truncate(u8, u16),
    Close(u8),
    Dup(u8, u8),
    Bind(u8),
    Pipe,
    Fill(u8, u8),
    Drain(u8),
    Epoll,
    Watch(u8, u8),
    Put(u8),
    Take(u8),
    WriteFile(u8, usize),
    Clear,
    Input,
    Push(u8),
    EndInput,
    Fork,
}

fn op() -> impl Strategy<Value = Op> {
    let (p, d) = (|| 0u8..12, || 0u8..12);
    prop_oneof![
        3 => p().prop_map(Op::Mkdir),
        2 => (p(), any::<bool>()).prop_map(|(p, dir)| Op::Remove(p, dir)),
        2 => (p(), p()).prop_map(|(a, b)| Op::Rename(a, b)),
        3 => (p(), any::<bool>()).prop_map(|(p, cut)| Op::Open(p, cut)),
        3 => (d(), 0u16..30_000).prop_map(|(d, at)| Op::Write(d, at)),
        1 => (d(), 0u16..30_000).prop_map(|(d, len)| Op::Truncate(d, len)),
        2 => d().prop_map(Op::Close),
        1 => (d(), d()).prop_map(|(a, b)| Op::Dup(a, b)),
        1 => p().prop_map(Op::Bind),
        1 => Just(Op::Pipe),
        2 => (d(), 1u8..200).prop_map(|(d, n)| Op::Fill(d, n)),
        1 => d().prop_map(Op::Drain),
        1 => Just(Op::Epoll),
        2 => (d(), d()).prop_map(|(e, d)| Op::Watch(e, d)),
        2 => (0u8..4).prop_map(Op::Put),
        1 => (0u8..4).prop_map(Op::Take),
        2 => (p(), 0..3 * BLOCK).prop_map(|(p, n)| Op::WriteFile(p, n)),
        1 => Just(Op::Clear),
        1 => Just(Op::Input),
        1 => (1u8..200).prop_map(Op::Push),
        1 => Just(Op::EndInput),
        3 => Just(Op::Fork),
    ]
}

/// One of the paths `/x`, `/x/y` with `x` and `y` of 0 to 2.
fn path(p: u8) -> Vec<u8> {
    match (p % 3, p / 3) {
        (x, 0) => format!("/{x}"),
        (x, y) => format!("/{x}/{}", y - 1),
    }
    .into_bytes()
}

/// An entry of `/run/rhizo` the kernel puts or takes.
fn place(l: u8) -> Place<'static> {
    match l {
        0 => Place::Kernel,
        1 => Place::Cell(b"a"),
        2 => Place::Cell(b"b"),
        _ => Place::Chan(b"a"),
    }
}

fn apply(fs: &mut Fs, op: &Op) -> Result<()> {
    match *op {
        Op::Mkdir(p) => fs.mkdir(None, &path(p)),
        Op::Remove(p, dir) => fs.unlink(None, &path(p), dir),
        Op::Rename(a, b) => fs.rename(None, &path(a), None, &path(b)),
        Op::Open(p, truncate) => fs
            .open(None, &path(p), OpenFlags { truncate, ..RW }, 2)
            .map(drop),
        Op::Write(d, at) => fs.write(d.into(), b"data", Some(at.into())).map(drop),
        Op::Truncate(d, len) => fs.truncate(d.into(), len.into()),
        Op::Close(d) => fs.close(d.into()),
        Op::Dup(a, b) => fs.dup(a.into(), b.into(), true, false).map(drop),
        Op::Bind(p) => fs.bind_name(None, &path(p), 7),
        Op::Pipe => fs.pipe(true, false).map(drop),
        Op::Fill(d, n) => fs.write_pipe(d.into(), &vec![1; n.into()]).map(drop),
        Op::Drain(d) => fs.read_pipe(d.into(), 50, &mut |_| true).map(drop),
        Op::Epoll => fs.epoll_create(false).map(drop),
        Op::Watch(e, d) => fs.epoll_ctl(e.into(), EpollOp::Add, d.into(), 1, 0),
        Op::Put(l) => fs.rhizo_put(place(l), Kept::Grant(l.into())),
        Op::Take(l) => fs.rhizo_take(place(l)).map(drop),
        Op::WriteFile(p, n) => fs.write_file(&path(p), &vec![3; n]),
        Op::Clear => fs.rhizo_clear().map(drop),
        Op::Input => fs.host_input(),
        Op::Push(n) => fs.push_input(&vec![3; n.into()]),
        Op::EndInput => fs.close_input(),
        Op::Fork => Ok(()),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    /// Whatever cells and their forks do: an operation copies no more than
    /// it asked for, one refused leaves its cell as it was, with what it
    /// asked for the same operation does not ask again, and no cell counts
    /// more names than it holds.
    #[test]
    fn copies_are_asked_for(ops in prop::collection::vec((0usize..4, op(), any::<bool>()), 1..60)) {
        let mut cells = vec![Fs::new()];
        for (cell, op, refuse) in ops {
            let n = cells.len();
            let fs = &mut cells[cell % n];
            if matches!(op, Op::Fork) {
                let copy = fs.clone();
                prop_assert!(copy.shares_with(fs) && copy.is_shared() && fs.is_shared());
                cells.push(copy);
                continue;
            }
            // Every other one has a memory limit, and all the room it asks.
            let limited = cell % n % 2 == 0;
            match limited {
                true => fs.own_lent(fs.own_copies().lent),
                false => fs.own(),
            }
            prop_assert_eq!(fs.own_cost(), (0, 0));
            let (before, charged) = (encoded(fs), fs.charged());
            let shared = shared_records(fs);
            let kept = fs.kept();
            let cost = match &op {
                Op::WriteFile(p, n) => Some(fs.write_file_cost(&path(*p), *n)),
                _ => None,
            };
            let result = apply(fs, &op);
            if let Some((bytes, counted)) = cost {
                prop_assert!(fs.charged() <= charged + counted, "{:?}", op);
                prop_assert!(fs.charged() + fs.kept() <= charged + kept + bytes, "{:?}", op);
            }
            prop_assert_eq!(took(fs, &shared), 0, "not asked: {:?}", op);
            if result == Err(Error::NoMemory) {
                prop_assert_eq!(&encoded(fs), &before, "refused: {:?}", op);
                prop_assert_eq!(fs.charged(), charged);
                if !refuse {
                    let copies = fs.copies();
                    fs.grant();
                    if limited {
                        fs.lend(copies.lent);
                    }
                    let result = apply(fs, &op);
                    fs.end_grant();
                    let _ = fs.end_lend();
                    prop_assert!(took(fs, &shared) <= copies.bytes, "more than asked: {:?}", op);
                    prop_assert_ne!(result, Err(Error::NoMemory), "asks again: {:?}", op);
                }
            }
            prop_assert!(fs.owed <= fs.names, "counts more than it holds: {:?}", op);
        }
    }
}

/// The records of a cell other cells hold too: numbers and addresses.
struct SharedRecords {
    inodes: Vec<(usize, *const Inode, u64)>,
    objects: Vec<(usize, *const io::Object, u64)>,
}

/// What a change to `r` copies: all its `size` if others hold it, its record
/// alone if a cell that lent it still points to it.
fn copied<T>(r: &Arc<T>, size: u64) -> Option<u64> {
    match (Arc::strong_count(r), Arc::weak_count(r)) {
        (1, 0) => None,
        (1, _) => Some(size_of::<T>() as u64),
        _ => Some(size),
    }
}

fn shared_records(t: &Tables) -> SharedRecords {
    let inodes = t.inodes.iter().enumerate();
    let objects = t.objects.iter().enumerate();
    SharedRecords {
        inodes: inodes
            .filter_map(|(n, r)| Some((n, r.as_ref()?)))
            .filter_map(|(n, r)| Some((n, Arc::as_ptr(r), copied(r, weight(r))?)))
            .collect(),
        objects: objects
            .filter_map(|(n, r)| Some((n, r.as_ref()?)))
            .filter_map(|(n, r)| Some((n, Arc::as_ptr(r), copied(r, r.size())?)))
            .collect(),
    }
}

/// Bytes `fs` has copies of now, of the records it shared: of each changed
/// for another, what both have at most.
fn took(fs: &Fs, shared: &SharedRecords) -> u64 {
    let inodes = shared
        .inodes
        .iter()
        .map(|&(n, was, size)| match &fs.inodes[n] {
            Some(r) if Arc::as_ptr(r) != was => size.min(weight(r).max(copies::RECORD)),
            _ => 0,
        });
    let objects = shared
        .objects
        .iter()
        .map(|&(n, was, size)| match &fs.objects[n] {
            Some(r) if Arc::as_ptr(r) != was => size.min(r.size().max(copies::RECORD)),
            _ => 0,
        });
    inodes.sum::<u64>() + objects.sum::<u64>()
}

/// Runs `f` on `fs` given all it asks for; the names it counted.
fn given(fs: &mut Fs, mut f: impl FnMut(&mut Fs) -> Result<()>) -> u64 {
    fs.own();
    match f(fs) {
        Err(Error::NoMemory) => {
            let names = fs.copies().names;
            fs.grant();
            f(fs).unwrap();
            fs.end_grant();
            names
        }
        done => {
            done.unwrap();
            0
        }
    }
}

/// A copy counts the names of a directory before it changes it, once, also
/// if its source changed the directory first and nothing is left to copy.
#[test]
fn inherited_names_are_counted_once() {
    for source_first in [false, true] {
        let mut source = Fs::new();
        source.mkdir(None, b"/d").unwrap();
        for i in 0..100 {
            source.mkdir(None, format!("/d/{i}").as_bytes()).unwrap();
        }
        let names = source.names;
        let mut copy = source.clone();
        let remove = |p: &'static [u8]| move |fs: &mut Fs| fs.unlink(None, p, true);
        if source_first {
            assert_eq!(
                given(&mut source, remove(b"/d/1")),
                0,
                "it has counted them"
            );
        }
        let mut counted = given(&mut copy, remove(b"/d/2"));
        assert!(counted > 100 * NAME_COST && counted <= names, "{counted}");
        // `/` holds the rest, one name: counted by either.
        counted += given(&mut copy, remove(b"/d/3"));
        counted += given(&mut copy, |fs| fs.mkdir(None, b"/e"));
        assert_eq!(counted, names);
        assert_eq!(given(&mut copy, remove(b"/d/4")), 0);
        assert_eq!(given(&mut copy, |fs| fs.mkdir(None, b"/f")), 0);
    }
}

/// A copy of a copy counts what it holds, whatever its source counted.
#[test]
fn a_copy_of_a_copy_counts_for_itself() {
    let mut a = Fs::new();
    a.mkdir(None, b"/d").unwrap();
    let mut b = a.clone();
    let names = given(&mut b, |fs| fs.mkdir(None, b"/e"));
    assert!(names > 0);
    let mut c = b.clone();
    assert!(given(&mut c, |fs| fs.mkdir(None, b"/f")) > names);
}

/// Records an operation changes besides the directory of its path are asked
/// for as well: a file cut short, a directory moved to another one, an open
/// file whose name another file takes.
#[test]
fn every_record_changed_is_asked_for() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/a").unwrap();
    fs.mkdir(None, b"/b").unwrap();
    // More than the names the other directories lose.
    for i in 0..10 {
        fs.mkdir(None, format!("/a/{i}").as_bytes()).unwrap();
    }
    fs.put_file(b"/new", b"").unwrap();
    fs.put_file(b"/old", &vec![1; 64 * BLOCK]).unwrap();
    let fd = fs.open(None, b"/old", RW, 2).unwrap();
    type Change<'a> = &'a dyn Fn(&mut Fs) -> Result<()>;
    let ops: [(&str, Change<'_>); 3] = [
        ("truncate", &|fs| fs.truncate(fd, 32 * BLOCK as u64)),
        ("move", &|fs| fs.rename(None, b"/a", None, b"/b/a")),
        ("replace", &|fs| fs.rename(None, b"/new", None, b"/old")),
    ];
    for (what, op) in ops {
        let mut copy = fs.clone();
        copy.own();
        let shared = shared_records(&copy);
        assert_eq!(op(&mut copy), Err(Error::NoMemory), "{what}");
        assert_eq!(took(&copy, &shared), 0, "{what}");
        let asked = copy.copies().bytes;
        copy.grant();
        assert_eq!(op(&mut copy), Ok(()), "{what}");
        let took = took(&copy, &shared);
        assert!(took > 0 && took <= asked, "{what}: {took} of {asked}");
    }
}

/// What a copy is said to cost covers all the kernel changes in one before
/// it runs: its sockets, and every entry of its `/run/rhizo`.
#[test]
fn a_copys_cost_covers_its_handles() {
    let mut fs = Fs::new();
    for i in 0..60u32 {
        let name = format!("handle{i}");
        fs.rhizo_put(Place::Cell(name.as_bytes()), Kept::Grant(i))
            .unwrap();
    }
    for l in 0..4 {
        fs.rhizo_put(place(l), Kept::Grant(100 + u32::from(l)))
            .unwrap();
    }
    fs.inherit(); // a template, whose copies note what they got
    let mut copy = fs.clone();
    let cost = copy.rhizo_cost();
    copy.own();
    let shared = shared_records(&copy);
    copy.unasked(|t| {
        t.map_sockets(|h| h + 1);
        for l in 0..4 {
            t.rhizo_take(place(l)).unwrap();
            t.rhizo_put(place(l), Kept::Grant(0)).unwrap();
        }
    });
    let copied = took(&copy, &shared);
    assert!(copied > 60 * 64, "{copied}");
    assert!(copied + copy.size() <= cost, "{copied} of {cost}");
}

/// Limits set on a copy are read at once and by its own copies, cost no
/// copy of the tables, and hold for its calls.
#[test]
fn limits_of_a_copy_wait_for_its_own_tables() {
    let source = Fs::new();
    let mut copy = source.clone();
    copy.set_limits(4, 1);
    assert!(copy.shares_with(&source));
    let mut second = copy.clone();
    for fs in [&copy, &second] {
        assert_eq!((fs.limits(), fs.sockets_left()), ((4, 1), 1));
    }
    second.own();
    assert_eq!(second.dup(0, 0, false, false), Ok(3));
    assert_eq!(second.dup(0, 0, false, false), Err(Error::TooManyFiles));
    assert_eq!(second.limits(), (4, 1));
    second.set_limits(5, 1);
    assert_eq!(second.dup(0, 0, false, false), Ok(4));
    assert_ne!(source.limits(), (4, 1), "the source's stay");
}

/// Owners of a view that lose it together share tables again: one that had
/// counted its names does not count them again, whichever comes first, and
/// a copy that had not still does.
#[test]
fn owners_of_a_lost_view_count_their_names_once() {
    for copy_first in [false, true] {
        let (mut source, volume) = view_tests::shared();
        let names = source.names;
        assert!(names > 0);
        let mut copy = source.clone();
        let mut owners = [&mut source, &mut copy];
        if copy_first {
            owners.reverse();
        }
        let mut last = None;
        for owner in owners {
            drop(owner.keep_own(&volume, &mut last).unwrap());
        }
        drop(last);
        assert!(source.shares_with(&copy));
        let make = |fs: &mut Fs| fs.mkdir(None, b"/new");
        let counted = (given(&mut source, make), given(&mut copy, make));
        assert_eq!(counted, (0, names), "copy first: {copy_first}");
    }
}

/// Names a fork inherited and did not count are not counted after a suspend
/// and a resume in place either, until it changes their directory.
#[test]
fn restored_names_stay_uncounted() {
    let mut source = Fs::new();
    source.mkdir(None, b"/d").unwrap();
    source.mkdir(None, b"/d/one").unwrap();
    source.mkdir(None, b"/d/two").unwrap();
    let mut copy = source.clone();
    assert_eq!((source.uncounted(), copy.uncounted()), (0, copy.names));
    let first = given(&mut copy, |fs| fs.mkdir(None, b"/e"));
    let left = copy.uncounted();
    assert!(first > 0 && left > 0);
    let mut back = Fs::decode(&encoded(&copy)).unwrap();
    assert_eq!(back.uncounted(), 0);
    back.count_tables();
    back.set_uncounted(left);
    let counted = given(&mut back, |fs| fs.unlink(None, b"/d/one", true));
    assert_eq!((counted, back.uncounted()), (left, 0));
    // Never more than it holds.
    back.set_uncounted(u64::MAX);
    assert_eq!(back.uncounted(), back.names);
}

/// Tables restored from a snapshot's bytes are counted once: at the
/// restore, and not again by the first change after a copy was made.
#[test]
fn restored_tables_are_counted_once() {
    let mut fs = Fs::new();
    fs.put_file(b"/f", b"text").unwrap();
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    let mut back = Fs::decode(&bytes).unwrap();
    assert_eq!(back.own_bytes(), 0);
    let tables = back.count_tables();
    assert!(tables > 0);
    assert_eq!((back.own_bytes(), back.count_tables()), (tables, 0));
    let mut copy = back.clone();
    assert_eq!((copy.own_bytes(), copy.count_tables()), (0, 0));
    assert_eq!(back.own_cost(), (tables, 0));
    assert_eq!(copy.own_cost(), (tables, tables));
}

/// Runs `a` and `b` on two threads that start as closely as they can.
fn at_once<R: Send>(a: impl FnOnce() -> R + Send, b: impl FnOnce() -> R + Send) -> (R, R) {
    use std::sync::atomic::{AtomicU32, Ordering};
    let ready = AtomicU32::new(0);
    let start = || {
        ready.fetch_add(1, Ordering::SeqCst);
        while ready.load(Ordering::SeqCst) < 2 {
            std::hint::spin_loop();
        }
    };
    std::thread::scope(|s| {
        let other = s.spawn(|| {
            start();
            b()
        });
        start();
        (a(), other.join().unwrap())
    })
}

/// Two copies on two CPUs give up the same blocks at once, each its own way:
/// for each block just one of them leaves it to the other, who frees it.
#[test]
fn a_block_two_give_up_at_once_is_kept_once() {
    const BLOCKS: u64 = 64;
    fn cut(fs: &mut Fs) {
        let fd = fs.unasked(|t| t.open(None, b"/f", RW, 1)).unwrap();
        fs.unasked(|t| t.truncate(fd, 0)).unwrap();
    }
    fn unlink(fs: &mut Fs) {
        fs.unasked(|t| t.unlink(None, b"/f", false)).unwrap();
    }
    let empty = |fs: &mut Fs| fs.put_file(b"/f", b"").unwrap();
    let ways: [fn(&mut Fs); 4] = [cut, unlink, empty, |_| {}];
    for round in 0..600 {
        let mut a = Fs::new();
        a.put_file(b"/f", &[7; BLOCKS as usize * BLOCK]).unwrap();
        let mut b = a.clone();
        b.count_as_source();
        a.own();
        b.own();
        let run = |mut fs: Fs, way: fn(&mut Fs)| {
            move || {
                way(&mut fs);
                fs.kept() / BLOCK as u64 + fs.leave()
            }
        };
        let (one, two) = at_once(run(a, ways[round % 4]), run(b, ways[round / 4 % 4]));
        assert_eq!(one + two, BLOCKS, "round {round}");
    }
}

/// Two copies write the same blocks again at once: for each block one copies
/// it while the other holds the old one, and the other has that to itself.
#[test]
fn a_block_two_write_at_once_is_copied_once() {
    const BLOCKS: usize = 16;
    for round in 0..600 {
        let mut a = Fs::new();
        a.put_file(b"/f", &[7; BLOCKS * BLOCK]).unwrap();
        let mut b = a.clone();
        b.count_as_source();
        a.own();
        b.own();
        let run = |mut fs: Fs| {
            move || {
                let fd = fs.unasked(|t| t.open(None, b"/f", RW, 1)).unwrap();
                for at in 0..BLOCKS as u64 {
                    let wrote = fs.unasked(|t| {
                        t.write_with(fd, at * BLOCK as u64, 8, |b| {
                            b.fill(1);
                            true
                        })
                    });
                    assert_eq!(wrote, Ok(Some(8)));
                }
                fs.copied()
            }
        };
        let (one, two) = at_once(run(a), run(b));
        assert_eq!(one + two, BLOCKS as u64, "round {round}");
    }
}

/// However a file goes (its name, a view it is in, or into a directory's
/// volume), its place is there for another: a cell holds as many as it may,
/// and no more.
#[test]
fn every_place_given_back_is_used_again() {
    let mut other = Fs::new();
    for i in 0..10 {
        other.put_file(format!("/d/{i}").as_bytes(), b"").unwrap();
    }
    let view = other.snapshot(b"/d").unwrap();
    let mut fs = Fs::new();
    fs.mkdir(None, b"/work").unwrap();
    let mut filled = 0;
    let mut fill = |fs: &mut Fs, more: usize| {
        for _ in 0..more {
            filled += 1;
            fs.put_file(format!("/work/{filled}").as_bytes(), b"")
                .unwrap();
        }
        let one_more = fs.put_file(b"/more", b"");
        assert_eq!(one_more, Err(Error::NoSpace));
    };
    fs.mount_snapshot(b"/v", &view).unwrap();
    fill(&mut fs, INODES_MAX - 2 - 11);
    fs.unlink(None, b"/work/7", false).unwrap();
    fs.unlink(None, b"/work/9", false).unwrap();
    fill(&mut fs, 2);
    fs.unmount(b"/v").unwrap(); // its directory stays
    fill(&mut fs, 10);
    // A copy goes on from its source's, and what a snapshot holds looks for
    // the first place itself.
    fs.unlink(None, b"/work/11", false).unwrap();
    let mut restored = Fs::decode(&encoded(&fs)).unwrap();
    for fs in [&mut fs.clone(), &mut restored] {
        fs.put_file(b"/work/new", b"").unwrap();
        assert_eq!(fs.put_file(b"/more", b""), Err(Error::NoSpace));
    }
    let lock = |t| -> Box<dyn view::Lock> { Box::new(std::sync::Mutex::new(Tree::new(t))) };
    fs.share(b"/work", lock).unwrap();
    for i in 0..INODES_MAX - 3 {
        fs.put_file(format!("/x{i}").as_bytes(), b"").unwrap();
    }
    assert_eq!(fs.put_file(b"/more", b""), Err(Error::NoSpace));
}

/// What others share of the files of a cell that is gone is held while they
/// do, and counted; the rest goes at once.
#[test]
fn held_files_stay_while_shared() {
    let write = |fs: &mut Fs, path: &[u8], at: usize| {
        fs.own();
        fs.unasked(|fs| {
            let fd = fs.open(None, path, RW, 2).unwrap();
            assert_eq!(fs.write(fd, &[2], Some((at * BLOCK) as u64)), Ok(1));
            assert_eq!(fs.close(fd), Ok(()));
        });
    };
    for wrote in 0..=2 {
        let mut source = Fs::new();
        for path in [b"/a", b"/b"] {
            source.write_file(path, &[1; 3 * BLOCK]).unwrap();
        }
        let mut copies = [source.clone(), source.clone()];
        let blocks = [(b"/b", 2), (b"/a", 0), (b"/b", 0), (b"/a", 2), (b"/a", 1)];
        let (before, after) = blocks.split_at(wrote);
        for &(path, at) in before {
            for fs in &mut copies {
                write(fs, path, at);
            }
        }
        let block = source.page(source.lookup(None, b"/b").unwrap(), 2).unwrap();
        let name = block.name().unwrap();
        drop(block);
        let (mut held, shared) = source.leave_shared();
        assert_eq!(shared, 6 - wrote as u64);
        let there = name._block.strong_count() > 0;
        assert_eq!(there, wrote == 0, "what nobody else has goes");
        assert!(held.are_shared());
        for &(path, at) in after {
            for fs in &mut copies {
                write(fs, path, at);
                assert!(held.are_shared(), "block 1 of /b is");
            }
        }
        let [first, last] = copies;
        drop(first);
        assert!(held.are_shared());
        drop(last);
        assert!(!held.are_shared());
        assert!(!held.are_shared(), "and stays so");
    }
    let mut alone = Fs::new();
    alone.write_file(b"/a", &[1; BLOCK]).unwrap();
    let (mut held, shared) = alone.leave_shared();
    assert_eq!((held.are_shared(), shared), (false, 0));
}

/// Held, the tables and directories that copies share with a cell that is
/// gone stay as they were for the last copy too: it copies what it changes.
#[test]
fn held_directories_stay_while_shared() {
    let make = |fs: &mut Fs, path: &[u8]| {
        fs.own();
        fs.unasked(|fs| fs.write_file(path, b"x").unwrap());
    };
    for changed_before in [false, true] {
        let mut source = Fs::new();
        source.write_file(b"/d/a", b"a").unwrap();
        source.write_file(b"/e/b", b"b").unwrap();
        let mut copies = [source.clone(), source.clone()];
        if changed_before {
            copies.iter_mut().for_each(|fs| make(fs, b"/d/new"));
        }
        let (tables, dir) = (Arc::downgrade(&source.tables), |fs: &Fs| {
            let at = fs.lookup(None, b"/e").unwrap() as usize;
            Arc::downgrade(fs.inodes[at].as_ref().unwrap())
        });
        let record = dir(&source);
        let (mut held, _) = source.leave_shared();
        assert!(held.are_shared());
        assert_eq!(tables.strong_count() > 0, !changed_before, "all of it");
        let [first, mut last] = copies;
        drop(first);
        assert!(held.are_shared());
        make(&mut last, b"/e/new");
        assert!(!dir(&last).ptr_eq(&record), "a copy of the directory");
        assert!(record.strong_count() > 0, "which stays");
        assert!(held.are_shared(), "other records are");
        assert!(last.lookup(None, b"/d/a").is_ok() && last.lookup(None, b"/e/b").is_ok());
        drop(last);
        assert!(!held.are_shared());
        assert_eq!((record.strong_count(), tables.strong_count()), (0, 0));
    }
}

/// Held, what copies share of the pipes, counters and `epoll` instances of a
/// cell that is gone stays for the last copy too: it copies what it changes.
#[test]
fn held_objects_stay_while_shared() {
    for first_does in ["nothing", "changes", "ends"] {
        let mut source = Fs::new();
        let (_, pipe) = source.pipe(false, false).unwrap();
        source.write_pipe(pipe, b"unread").unwrap();
        let event = source.eventfd(1, false, false, false).unwrap();
        let epoll = source.epoll_create(false).unwrap();
        let change = |fs: &mut Fs| {
            fs.unasked(|fs| {
                fs.write_pipe(pipe, b"more").unwrap();
                fs.write_event(event, 1).unwrap();
                fs.epoll_ctl(epoll, EpollOp::Add, event, 1, 0).unwrap();
            });
        };
        let mut copies = [source.clone(), source.clone()];
        for fs in &mut copies {
            fs.own();
            fs.unasked(|fs| fs.write_file(b"/new", b"x").unwrap());
        }
        let objects = |fs: &Fs| -> Vec<_> {
            let there = fs.objects.iter().flatten();
            there.map(Arc::downgrade).collect()
        };
        let before = objects(&source);
        assert_eq!(before.len(), 3);
        let (mut held, _) = source.leave_shared();
        let [mut first, mut last] = copies;
        match first_does {
            "changes" => change(&mut first),
            "ends" => first = Fs::new(),
            _ => {}
        }
        assert!(held.are_shared());
        change(&mut last);
        for (new, old) in objects(&last).iter().zip(&before) {
            assert!(!new.ptr_eq(old), "{first_does}: a copy of it");
            assert!(old.strong_count() > 0, "{first_does}: which stays");
        }
        drop((first, last));
        assert!(!held.are_shared());
        assert!(before.iter().all(|old| old.strong_count() == 0));
    }
}

/// What a copy of a template copies of what it got from it counts until the
/// copy ends. What it shares with forks of its own counts while they hold it,
/// however often it forks.
#[test]
fn what_a_template_gave_counts_until_the_end() {
    let mut template = Fs::new();
    template.write_file(b"/a", b"template's").unwrap();
    template.write_file(b"/c", b"template's").unwrap();
    template.write_file(b"/d/b", b"template's").unwrap();
    let (_, pipe) = template.pipe(false, false).unwrap();
    template.write_pipe(pipe, b"unread").unwrap();
    let gone = template.pipe(false, false).unwrap();
    template.inherit();
    let mut copy = template.clone();
    let paid = |c: Copies| c.lent;
    let changes = |fs: &mut Fs, op: &dyn Fn(&mut Fs) -> Result<()>| {
        if op(fs).is_err() {
            let lent = paid(fs.copies());
            fs.grant();
            fs.lend(lent);
            let done = op(fs);
            fs.end_grant();
            assert_eq!(done, Ok(()));
            let _ = fs.end_lend(); // asked for, and not copied
        }
    };
    let file = |fs: &mut Fs| fs.write_file(b"/a", b"its own").map(|_| ());
    let input = |fs: &mut Fs| fs.write_pipe(pipe, b"more").map(|_| ());
    // Its tables count as its own from the start.
    copy.own_lent(paid(copy.own_copies()));
    assert_eq!(copy.lent(), 0);
    changes(&mut copy, &file);
    let one = copy.lent();
    changes(&mut copy, &input);
    let all = copy.lent();
    assert!(one > 0 && all > one, "{one} {all}");
    drop(template);
    assert_eq!((copy.lent_back(), copy.lent()), (0, all), "as before");

    // Its own, in the places of what it had.
    let new = |fs: &mut Fs| {
        fs.unasked(|fs| {
            fs.unlink(None, b"/c", false).unwrap();
            fs.close(gone.0).unwrap();
            fs.close(gone.1).unwrap();
            let files = [(&b"/c"[..], false), (b"/d/b", true)].map(|(path, truncate)| {
                let fd = (fs.open(None, path, OpenFlags { truncate, ..RW }, 2)).unwrap();
                fs.write(fd, b"its own", None).unwrap();
                fd
            });
            (files, fs.pipe(false, false).unwrap().1)
        })
    };
    let (own, own_pipe) = new(&mut copy);
    for _ in 0..3 {
        let fork = copy.clone();
        copy.own_lent(paid(copy.own_copies()));
        for fd in own {
            changes(&mut copy, &|fs| fs.write(fd, b"more", Some(1)).map(|_| ()));
        }
        changes(&mut copy, &|fs| {
            fs.write_pipe(own_pipe, b"more").map(|_| ())
        });
        changes(&mut copy, &file);
        changes(&mut copy, &input);
        let more = copy.lent() - all;
        assert!(more > 0);
        assert_eq!(copy.lent_back(), 0, "the fork holds it");
        drop(fork);
        assert_eq!((copy.lent_back(), copy.lent()), (more, all));
    }
}
