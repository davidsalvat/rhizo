//! Host tests of shared file views (design D11 of `add-cell-hierarchy`):
//! snapshot views (task 3.1) and live views (task 3.2).

use super::*;
use proptest::prelude::*;
use std::sync::Mutex;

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
/// As on Linux, asking to make what a read-only view already has, the
/// directory `dir` and its first file, is no change: `mkdir` and `O_EXCL`
/// say it exists, and `O_CREAT` opens it for reading. What is missing on
/// the way is missing.
fn what_exists_in_a_read_only_view(fs: &mut Fs, dir: &[u8]) {
    let file = names(fs, dir)[2].clone();
    let file = [dir, b"/", &file[..]].concat();
    assert_eq!(fs.mkdir(None, dir), Err(Error::Exists));
    assert_eq!(fs.mkdir(None, &file), Err(Error::Exists));
    let write = OpenFlags {
        create: false,
        ..RW
    };
    assert_eq!(fs.open(None, dir, write, 2).err(), Some(Error::IsDir));
    assert_eq!(fs.open(None, dir, RW, 2).err(), Some(Error::IsDir));
    let slash = [&file[..], b"/"].concat();
    let read_only = Err(Error::ReadOnly);
    assert_eq!(fs.unlink(None, &slash, false), read_only);
    assert_eq!(fs.rename(None, &slash, None, &file), read_only);
    let create = OpenFlags {
        create: true,
        ..RDONLY
    };
    assert_eq!(fs.open(None, dir, create, 0).err(), Some(Error::IsDir));
    let fd = fs.open(None, &file, create, 0).unwrap();
    assert!(read_fd(fs, fd).is_ok());
    fs.close(fd).unwrap();
    let new = OpenFlags {
        exclusive: true,
        ..RW
    };
    assert_eq!(fs.open(None, &file, new, 2).err(), Some(Error::Exists));
    let missing = [dir, b"/no/x"].concat();
    let new_dir = [dir, b"/new/"].concat();
    assert_eq!(fs.open(None, &new_dir, create, 0).err(), Some(Error::IsDir));
    assert_eq!(fs.mkdir(None, &new_dir), Err(Error::ReadOnly));
    assert_eq!(fs.open(None, &slash, create, 0).err(), Some(Error::IsDir));
    assert_eq!(fs.open(None, &missing, RW, 2).err(), Some(Error::NotFound));
    assert_eq!(fs.mkdir(None, &missing), Err(Error::NotFound));
}

const RDONLY: OpenFlags = OpenFlags {
    read: true,
    write: false,
    create: false,
    exclusive: false,
    truncate: false,
    append: false,
    directory: false,
    nofollow: false,
};
const DIR: OpenFlags = OpenFlags {
    directory: true,
    ..RDONLY
};
const MIB: usize = 1 << 20;

/// The host tests' lock: taking it twice is a bug, not a wait.
impl Lock for Mutex<Tree> {
    fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
        let mut tree = self.try_lock().expect("a volume is never locked twice");
        f(tree.tables());
    }

    fn tree(&self, f: &mut dyn FnMut(&mut Tree)) -> bool {
        f(&mut self.try_lock().expect("a volume is never locked twice"));
        true
    }

    fn copy(&self) -> Option<Box<dyn Lock>> {
        let mut tree = self.try_lock().expect("a volume is never locked twice");
        Some(Box::new(Mutex::new(tree.copy())))
    }
}

pub(super) fn lock(tree: Tables) -> Box<dyn Lock> {
    Box::new(Mutex::new(Tree::new(tree)))
}

fn read_fd(fs: &mut Fs, fd: Fd) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = fs.read(fd, &mut buf, Some(out.len() as u64))?;
        if n == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&buf[..n]);
    }
}

fn read_all(fs: &mut Fs, path: &[u8]) -> Result<Vec<u8>> {
    let fd = fs.open(None, path, RDONLY, 0)?;
    let out = read_fd(fs, fd);
    fs.close(fd)?;
    out
}

fn write_file(fs: &mut Fs, path: &[u8], data: &[u8]) -> Result<()> {
    let flags = OpenFlags {
        truncate: true,
        ..RW
    };
    let fd = fs.open(None, path, flags, 2)?;
    let written = fs.write(fd, data, None);
    fs.close(fd)?;
    written.map(|_| ())
}

fn names(fs: &mut Fs, path: &[u8]) -> Vec<Vec<u8>> {
    let fd = fs.open(None, path, DIR, 0).unwrap();
    let mut out = Vec::new();
    fs.read_dir(fd, |e| {
        out.push(e.name.clone());
        true
    })
    .unwrap();
    fs.close(fd).unwrap();
    out
}

fn list(items: &[&str]) -> Vec<Vec<u8>> {
    items.iter().map(|n| n.as_bytes().to_vec()).collect()
}

/// The descriptors a volume has open (for the cells holding its files).
fn open_in(volume: &Volume) -> usize {
    volume.with(|t| t.own.fds.iter().flatten().count())
}

/// A cell with a 16 MiB dataset in `/data` (16 files of 1 MiB) and a note
/// in `/data/sub`.
fn dataset() -> Fs {
    let mut fs = Fs::new();
    for i in 0..16u8 {
        fs.put_file(format!("/data/f{i}").as_bytes(), &vec![i; MIB])
            .unwrap();
    }
    fs.put_file(b"/data/sub/note", b"old").unwrap();
    fs
}

/// Spec `files`, "Dataset handed over": the receiver reads the contents as
/// they were at the grant, from the very blocks the owner holds (the
/// grant copies no data), and cannot write.
#[test]
fn snapshot_view_shares_blocks_and_keeps_the_grant() {
    let mut owner = dataset();
    let mut receiver = Fs::new();
    receiver.mkdir(None, b"/mnt").unwrap();
    let view = owner.snapshot(b"/data").unwrap();
    receiver.mount_snapshot(b"/mnt/data", &view).unwrap();
    for i in 0..16u8 {
        let (mine, theirs) = (format!("/mnt/data/f{i}"), format!("/data/f{i}"));
        let (a, _) = receiver.file_at(mine.as_bytes()).unwrap();
        let (b, size) = owner.file_at(theirs.as_bytes()).unwrap();
        assert_eq!(size, MIB as u64);
        for page in 0..(MIB / BLOCK) as u64 {
            let key = receiver.page(a, page).unwrap().key();
            assert!(key.is_some());
            assert_eq!(key, owner.page(b, page).unwrap().key(), "block shared");
        }
    }
    write_file(&mut owner, b"/data/sub/note", b"new").unwrap();
    owner.unlink(None, b"/data/f0", false).unwrap();
    assert_eq!(
        read_all(&mut receiver, b"/mnt/data/sub/note").unwrap(),
        b"old"
    );
    assert_eq!(
        read_all(&mut receiver, b"/mnt/data/f0").unwrap(),
        vec![0; MIB]
    );
    assert_eq!(read_all(&mut owner, b"/data/sub/note").unwrap(), b"new");
    // Writes of any kind fail with `EROFS`.
    let ro = Err(Error::ReadOnly);
    assert_eq!(receiver.open(None, b"/mnt/data/f1", RW, 2).map(|_| ()), ro);
    assert_eq!(receiver.open(None, b"/mnt/data/new", RW, 2).map(|_| ()), ro);
    assert_eq!(receiver.mkdir(None, b"/mnt/data/sub/d"), ro);
    assert_eq!(receiver.unlink(None, b"/mnt/data/f1", false), ro);
    assert_eq!(
        receiver.rename(None, b"/mnt/data/f1", None, b"/mnt/data/f9"),
        ro
    );
    assert_eq!(receiver.bind_name(None, b"/mnt/data/sock", 5), ro);
    what_exists_in_a_read_only_view(&mut receiver, b"/mnt/data/sub");
    let fd = receiver.open(None, b"/mnt/data/f1", RDONLY, 0).unwrap();
    assert_eq!(receiver.write(fd, b"x", None), Err(Error::BadFd));
    assert_eq!(receiver.truncate(fd, 0), Err(Error::Invalid));
    // Granting again, after revoking, refreshes it.
    receiver.unmount(b"/mnt/data").unwrap();
    let view = owner.snapshot(b"/data").unwrap();
    receiver.mount_snapshot(b"/mnt/data", &view).unwrap();
    assert_eq!(
        read_all(&mut receiver, b"/mnt/data/sub/note").unwrap(),
        b"new"
    );
    assert_eq!(
        receiver.stat(None, b"/mnt/data/f0").err(),
        Some(Error::NotFound)
    );
}

/// The view's records are charged to the receiver like files a fork
/// starts with, and leave with the view.
#[test]
fn snapshot_view_is_counted_and_revoked() {
    let owner = dataset();
    let mut receiver = Fs::new();
    receiver.put_file(b"/mine", b"mine").unwrap();
    let before = receiver.charged();
    receiver
        .mount_snapshot(b"/data", &owner.snapshot(b"/data").unwrap())
        .unwrap();
    let names_cost = (NAME_COST + 4) // `data`
        + 10 * (NAME_COST + 2) + 6 * (NAME_COST + 3) // `f0` to `f15`
        + (NAME_COST + 3) + (NAME_COST + 4); // `sub`, `note`
    let blocks = (16 * MIB + BLOCK) as u64 + (16 * MIB / BLOCK + 1) as u64 * SLOT_COST;
    assert_eq!(receiver.holds(), before + blocks + names_cost);
    // Its blocks count for who wrote them.
    assert_eq!(receiver.charged(), before + names_cost);
    let file = receiver.open(None, b"/data/f2", RDONLY, 0).unwrap();
    let dir = receiver.open(None, b"/data/sub", DIR, 0).unwrap();
    receiver.chdir(b"/data/sub").unwrap();
    receiver.unmount(b"/data").unwrap();
    // The mount point stays, empty; what was opened through it fails.
    assert_eq!(names(&mut receiver, b"/data"), list(&[".", ".."]));
    assert_eq!(receiver.getcwd().unwrap(), b"/data");
    let mut buf = [0u8; 4];
    assert_eq!(receiver.read(file, &mut buf, None), Err(Error::Io));
    assert_eq!(receiver.fstat(file), Err(Error::Io));
    assert_eq!(receiver.kind(dir), Err(Error::Io));
    assert_eq!(receiver.read_dir(dir, |_| true), Err(Error::Io));
    receiver.close(file).unwrap();
    receiver.close(dir).unwrap();
    assert_eq!(receiver.charged(), before + NAME_COST + 4);
    assert_eq!(receiver.unmount(b"/data"), Err(Error::Invalid));
    assert_eq!(read_all(&mut receiver, b"/mine").unwrap(), b"mine");
    let mut bytes = Vec::new();
    receiver.encode(&mut bytes);
    Fs::decode(&bytes).expect("consistent after a revocation");
}

/// Spec `files`, "Climbing out", on a snapshot view: `..` at its root
/// stays there, and renames across its boundary fail with `EXDEV`.
#[test]
fn snapshot_view_stays_inside() {
    let owner = dataset();
    let mut receiver = Fs::new();
    receiver.put_file(b"/secret", b"mine").unwrap();
    receiver.mkdir(None, b"/mnt").unwrap();
    receiver
        .mount_snapshot(b"/mnt/data", &owner.snapshot(b"/data").unwrap())
        .unwrap();
    let root = receiver.open(None, b"/mnt/data", DIR, 0).unwrap();
    for path in [&b"../../secret"[..], b"../secret", b"sub/../../../secret"] {
        assert_eq!(
            receiver.open(Some(root), path, RDONLY, 0).err(),
            Some(Error::NotFound)
        );
    }
    let up = receiver.stat(Some(root), b"../..").unwrap();
    assert_eq!(up, receiver.stat(None, b"/mnt/data").unwrap());
    receiver.chdir(b"/mnt/data/sub").unwrap();
    assert_eq!(
        read_all(&mut receiver, b"../../../note").err(),
        Some(Error::NotFound)
    );
    assert_eq!(read_all(&mut receiver, b"../sub/note").unwrap(), b"old");
    let exdev = Err(Error::CrossDevice);
    assert_eq!(receiver.rename(None, b"/mnt/data/f1", None, b"/f1"), exdev);
    assert_eq!(
        receiver.rename(None, b"/secret", None, b"/mnt/data/secret"),
        exdev
    );
    // The view's root neither moves nor goes.
    assert_eq!(
        receiver.rename(None, b"/mnt/data", None, b"/elsewhere"),
        Err(Error::Busy)
    );
    receiver
        .mount_snapshot(b"/empty", &Fs::new().snapshot(b"/").unwrap())
        .unwrap();
    assert_eq!(receiver.unlink(None, b"/empty", true), Err(Error::Busy));
    receiver.mkdir(None, b"/other").unwrap();
    assert_eq!(
        receiver.rename(None, b"/other", None, b"/empty"),
        Err(Error::Busy)
    );
    // Nothing is mounted inside a view, and no view of the kernel's
    // directory is taken.
    let snap = receiver.snapshot(b"/mnt").unwrap();
    assert_eq!(
        receiver.mount_snapshot(b"/mnt/data/again", &snap),
        Err(Error::ReadOnly)
    );
    receiver.rhizo_dir().unwrap();
    assert_eq!(receiver.snapshot(b"/run").err(), Some(Error::Busy));
    assert_eq!(receiver.snapshot(b"/").err(), Some(Error::Busy));
    assert_eq!(
        receiver.mount_snapshot(b"/run/rhizo/x", &snap),
        Err(Error::ReadOnly)
    );
}

/// A fork shares the view's records until one side changes them, and
/// what one copy does to its view leaves the other's alone. Unix socket
/// names stay out of a view; the encoding holds its files.
#[test]
fn snapshot_view_in_forks_and_snapshots() {
    let mut owner = dataset();
    owner.bind_name(None, b"/data/sock", 3).unwrap();
    let mut receiver = Fs::new();
    receiver
        .mount_snapshot(b"/v", &owner.snapshot(b"/data").unwrap())
        .unwrap();
    assert_eq!(receiver.stat(None, b"/v/sock").err(), Some(Error::NotFound));
    let mut fork = receiver.clone();
    fork.unmount(b"/v").unwrap();
    assert_eq!(names(&mut fork, b"/v"), list(&[".", ".."]));
    assert_eq!(read_all(&mut receiver, b"/v/sub/note").unwrap(), b"old");
    let mut bytes = Vec::new();
    receiver.encode(&mut bytes);
    let mut back = Fs::decode(&bytes).unwrap();
    assert_eq!(read_all(&mut back, b"/v/sub/note").unwrap(), b"old");
}

/// A view takes room in the receiver's inode table: one too large for
/// what is left is refused whole.
#[test]
fn snapshot_view_needs_room() {
    let mut owner = Fs::new();
    let mut receiver = Fs::new();
    for i in 0..INODES_MAX / 2 {
        owner.mkdir(None, format!("/d{i}").as_bytes()).unwrap();
        receiver.mkdir(None, format!("/r{i}").as_bytes()).unwrap();
    }
    let before = receiver.charged();
    let view = owner.snapshot(b"/").unwrap();
    assert_eq!(receiver.mount_snapshot(b"/v", &view), Err(Error::NoSpace));
    assert_eq!(receiver.charged(), before);
    assert_eq!(receiver.stat(None, b"/v").err(), Some(Error::NotFound));
}

/// A parent with `/work/a` ("A"), `/work/sub/b` ("B") and `/secret`, and
/// the volume of `/work`.
pub(super) fn shared() -> (Fs, Volume) {
    let mut owner = Fs::new();
    owner.put_file(b"/work/a", b"A").unwrap();
    owner.put_file(b"/work/sub/b", b"B").unwrap();
    owner.put_file(b"/secret", b"S").unwrap();
    let volume = owner.share(b"/work", lock).unwrap();
    (owner, volume)
}

/// Spec `linux-abi`, "Renaming without replacing", and the answers of design
/// D1 of `rename-without-replacing`: Linux's (6.18), from a C program, but
/// for `/run/rhizo` and the mount point of a live view, which are `rename`'s.
#[test]
fn rename_without_replacing() {
    let mut fs = Fs::new();
    for file in ["/f", "/g", "/e/x", "/ro/f", "/ro/g"] {
        fs.put_file(file.as_bytes(), file.as_bytes()).unwrap();
    }
    fs.mkdir(None, b"/d").unwrap();
    fs.mkdir(None, b"/d/s").unwrap();
    let copy = fs.snapshot(b"/ro").unwrap();
    fs.mount_snapshot(b"/copy", &copy).unwrap();
    let (_owner, volume) = shared();
    fs.mount_live(b"/live", &volume, true).unwrap();
    fs.mount_live(b"/read", &volume, false).unwrap();
    fs.rhizo_put(Place::Chan(b"tools"), Kept::Socket(7))
        .unwrap();
    let charged = fs.charged();
    for (from, to, answer) in [
        ("/f", "/g", Error::Exists),
        ("/f", "/f", Error::Exists),
        ("/f", "/d", Error::Exists),
        ("/f/", "/g", Error::Exists),
        ("/d", "/f", Error::Exists),
        ("/d", "/e", Error::Exists),
        ("/d", "/d/s", Error::Exists),
        ("/f", "/copy", Error::Exists),
        ("/f", ".", Error::Exists),
        ("/f", "..", Error::Exists),
        ("/f", "/", Error::Exists),
        ("/live/a", "/live/sub/b", Error::Exists),
        ("/no", "/g", Error::NotFound),
        ("/no", "/new", Error::NotFound),
        ("/f", "/no/x", Error::NotFound),
        ("/f/", "/new", Error::NotDir),
        ("/f", "/new/", Error::NotDir),
        ("/d", "/d/new", Error::Invalid),
        (".", "/new", Error::Busy),
        ("/copy", "/new", Error::Busy),
        ("/f", "/copy/f", Error::CrossDevice),
        ("/f", "/copy/new", Error::CrossDevice),
        ("/f", "/live/a", Error::CrossDevice),
        ("/f", "/live/new", Error::CrossDevice),
        ("/f", "/live", Error::CrossDevice),
        ("/live", "/new", Error::CrossDevice),
        ("/copy/f", "/copy/g", Error::ReadOnly),
        ("/copy/f", "/copy/new", Error::ReadOnly),
        ("/read/a", "/read/sub/b", Error::ReadOnly),
        ("/read/a", "/read/new", Error::ReadOnly),
        ("/f", "/run/rhizo/chan/tools", Error::ReadOnly),
        ("/f", "/run/rhizo/new", Error::ReadOnly),
        ("/run/rhizo/chan/tools", "/new", Error::ReadOnly),
    ] {
        let got = fs.rename_new(None, from.as_bytes(), None, to.as_bytes());
        assert_eq!(got, Err(answer), "{from} to {to}");
    }
    assert_eq!(fs.charged(), charged, "nothing changed");
    for file in ["/f", "/g", "/e/x"] {
        assert_eq!(read_all(&mut fs, file.as_bytes()).unwrap(), file.as_bytes());
    }
    // A free name takes files and directories, and costs what it is longer.
    fs.rename_new(None, b"/f", None, b"/longer").unwrap();
    assert_eq!(fs.charged(), charged + 5);
    assert_eq!(read_all(&mut fs, b"/longer").unwrap(), b"/f");
    fs.rename_new(None, b"/longer", None, b"/f").unwrap();
    fs.rename_new(None, b"/d/", None, b"/e/d/").unwrap();
    assert_eq!(names(&mut fs, b"/e/d"), list(&[".", "..", "s"]));
    fs.rename_new(None, b"/live/a", None, b"/live/sub/a")
        .unwrap();
    assert_eq!(read_all(&mut fs, b"/live/sub/a").unwrap(), b"A");
}

/// Spec `linux-abi`, "Two cells take one name": holders of one live view on
/// two threads each move a file to the same free name. One has it, and the
/// other's file stays where it was.
#[test]
fn rename_without_replacing_gives_a_name_once() {
    struct Waits(Mutex<Tables>);
    impl Lock for Waits {
        fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
            f(&mut self.0.lock().unwrap());
        }
    }
    let mut owner = Fs::new();
    owner.mkdir(None, b"/work").unwrap();
    let volume = owner
        .share(b"/work", |t| Box::new(Waits(Mutex::new(t))))
        .unwrap();
    let mut child = Fs::new();
    child.mount_live(b"/work", &volume, true).unwrap();
    const ROUNDS: usize = 500;
    let start = std::sync::Barrier::new(2);
    let take = |mut fs: Fs, me: &'static str| {
        let start = &start;
        move || {
            let mut won = Vec::new();
            for i in 0..ROUNDS {
                let mine = format!("/work/{me}{i}");
                write_file(&mut fs, mine.as_bytes(), me.as_bytes()).unwrap();
                start.wait();
                let name = format!("/work/name{i}");
                let got = fs.rename_new(None, mine.as_bytes(), None, name.as_bytes());
                assert!(matches!(got, Ok(()) | Err(Error::Exists)), "{got:?}");
                won.push(got.is_ok());
            }
            won
        }
    };
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(take(owner.clone(), "a"));
        let b = s.spawn(take(child, "b"));
        (a.join().unwrap(), b.join().unwrap())
    });
    for i in 0..ROUNDS {
        assert_ne!(a[i], b[i], "one of the two has name {i}");
        let (winner, loser) = if a[i] { ("a", "b") } else { ("b", "a") };
        let mut read = |path: String| read_all(&mut owner, path.as_bytes());
        assert_eq!(read(format!("/work/name{i}")).unwrap(), winner.as_bytes());
        let kept = read(format!("/work/{loser}{i}"));
        assert_eq!(kept.unwrap(), loser.as_bytes(), "still under its name");
        let gone = read(format!("/work/{winner}{i}"));
        assert_eq!(gone, Err(Error::NotFound));
    }
}

/// Spec `files`, "Shared work directory": a read-write receiver's file is
/// read by the parent at once, and by a read-only receiver, which cannot
/// write.
#[test]
fn live_view_shared_work_directory() {
    let (mut parent, volume) = shared();
    let mut child = Fs::new();
    child.mount_live(b"/work", &volume, true).unwrap();
    let mut reader = Fs::new();
    reader.mkdir(None, b"/mnt").unwrap();
    reader.mount_live(b"/mnt/work", &volume, false).unwrap();
    write_file(&mut child, b"/work/out", b"result").unwrap();
    assert_eq!(read_all(&mut parent, b"/work/out").unwrap(), b"result");
    assert_eq!(read_all(&mut reader, b"/mnt/work/out").unwrap(), b"result");
    // And back: the parent's change reaches both at once.
    write_file(&mut parent, b"/work/a", b"A2").unwrap();
    assert_eq!(read_all(&mut child, b"/work/a").unwrap(), b"A2");
    let ro = Err(Error::ReadOnly);
    let at = b"/mnt/work/out";
    assert_eq!(reader.open(None, at, RW, 2).map(|_| ()), ro);
    let append = OpenFlags {
        write: true,
        append: true,
        ..RDONLY
    };
    assert_eq!(reader.open(None, at, append, 1).map(|_| ()), ro);
    assert_eq!(reader.open(None, b"/mnt/work/new", RW, 2).map(|_| ()), ro);
    assert_eq!(reader.mkdir(None, b"/mnt/work/d"), ro);
    assert_eq!(reader.unlink(None, at, false), ro);
    assert_eq!(reader.rename(None, at, None, b"/mnt/work/o2"), ro);
    what_exists_in_a_read_only_view(&mut reader, b"/mnt/work/sub");
    let fd = reader.open(None, at, RDONLY, 0).unwrap();
    assert_eq!(reader.write(fd, b"x", None), Err(Error::BadFd));
    assert_eq!(reader.truncate(fd, 0), Err(Error::Invalid));
    // Directories list the same entries for everyone.
    let all = list(&[".", "..", "a", "out", "sub"]);
    assert_eq!(names(&mut parent, b"/work"), all);
    assert_eq!(names(&mut child, b"/work"), all);
    assert_eq!(names(&mut reader, b"/mnt/work"), all);
    let (p, r) = (
        parent.stat(None, b"/work/out").unwrap(),
        reader.stat(None, b"/mnt/work/out").unwrap(),
    );
    assert_eq!((p.ino, p.size, p.kind), (r.ino, 6, Kind::File));
}

/// A directory of a live view read in parts gives every name that stays,
/// whoever removes or makes others in between.
#[test]
fn live_view_directory_changes_while_read() {
    let (mut owner, volume) = shared();
    owner.mkdir(None, b"/work/many").unwrap();
    let path = |i: usize| format!("/work/many/{i}").into_bytes();
    for i in 10..30 {
        write_file(&mut owner, &path(i), b"").unwrap();
    }
    let mut reader = Fs::new();
    reader.mount_live(b"/w", &volume, true).unwrap();
    let fd = reader.open(None, b"/w/many", DIR, 0).unwrap();
    let mut read = Vec::new();
    loop {
        let start = read.len();
        reader
            .read_dir(fd, |e| {
                let room = read.len() < start + 7;
                if room {
                    read.push(e.name.clone());
                }
                room
            })
            .unwrap();
        if read.len() == start {
            break;
        }
        for name in read[start..].iter().filter(|n| n[0] != b'.') {
            let name = [b"/work/many/", &name[..]].concat();
            owner.unlink(None, &name, false).unwrap();
        }
        write_file(&mut reader, b"/w/many/0", b"").unwrap();
    }
    let all: Vec<_> = (10..30).map(|i| format!("{i}").into_bytes()).collect();
    assert_eq!(read[2..], all);
}

/// The owner sees no difference: what it had open in the subtree, its
/// working directory there and what it holds stay as they were.
#[test]
fn live_view_owner_sees_no_difference() {
    let mut owner = Fs::new();
    owner.put_file(b"/work/a", b"hello").unwrap();
    owner.put_file(b"/work/sub/b", b"B").unwrap();
    owner.put_file(b"/keep", b"K").unwrap();
    let file = owner.open(None, b"/work/a", RW, 2).unwrap();
    let mut buf = [0u8; 2];
    owner.read(file, &mut buf, None).unwrap();
    let dir = owner.open(None, b"/work", DIR, 0).unwrap();
    let mut first = Vec::new();
    owner
        .read_dir(dir, |e| {
            if first.len() == 2 {
                return false;
            }
            first.push(e.name.clone());
            true
        })
        .unwrap();
    owner.chdir(b"/work/sub").unwrap();
    let charged = owner.charged();
    let stat = owner.stat(None, b"/work/a").unwrap();
    owner.share(b"/work", lock).unwrap();
    assert_eq!(owner.charged(), charged);
    assert_eq!(owner.getcwd().unwrap(), b"/work/sub");
    assert_eq!(read_all(&mut owner, b"b").unwrap(), b"B");
    assert_eq!(read_all(&mut owner, b"../a").unwrap(), b"hello");
    assert_eq!(owner.read(file, &mut buf, None), Ok(2));
    assert_eq!(&buf, b"ll", "the offset stays");
    owner.write(file, b"!", None).unwrap();
    assert_eq!(read_all(&mut owner, b"/work/a").unwrap(), b"hell!");
    let mut rest = Vec::new();
    owner
        .read_dir(dir, |e| {
            rest.push(e.name.clone());
            true
        })
        .unwrap();
    assert_eq!(first, list(&[".", ".."]));
    assert_eq!(rest, list(&["a", "sub"]));
    let now = owner.stat(None, b"/work/a").unwrap();
    assert_eq!((now.kind, now.size), (stat.kind, stat.size));
    assert_eq!(owner.fstat(file).unwrap().unwrap().ino, now.ino);
    assert_eq!(owner.seek(file, 0, Whence::End), Ok(5));
    assert_eq!(read_all(&mut owner, b"/keep").unwrap(), b"K");
    assert_eq!(
        names(&mut owner, b"/"),
        list(&[".", "..", "dev", "keep", "work"])
    );
    owner.chdir(b"/").unwrap();
    assert_eq!(owner.getcwd().unwrap(), b"/");
}

/// Spec `files`, "Climbing out", on a live view: from its root, from a
/// directory in it and as the working directory, `..` stays in the
/// volume, and renames across its boundary fail with `EXDEV`.
#[test]
fn live_view_climbing_out() {
    let (mut owner, volume) = shared();
    let mut receiver = Fs::new();
    receiver.put_file(b"/mine/secret", b"M").unwrap();
    receiver.mount_live(b"/v", &volume, true).unwrap();
    let root = receiver.open(None, b"/v", DIR, 0).unwrap();
    let sub = receiver.open(None, b"/v/sub", DIR, 0).unwrap();
    for (base, path) in [
        (root, &b"../../secret"[..]),
        (root, b"../mine/secret"),
        (sub, b"../../../secret"),
        (sub, b"../../mine/secret"),
    ] {
        assert_eq!(
            receiver.open(Some(base), path, RDONLY, 0).err(),
            Some(Error::NotFound)
        );
    }
    let fd = receiver.open(Some(sub), b"../../a", RDONLY, 0).unwrap();
    assert_eq!(read_fd(&mut receiver, fd).unwrap(), b"A");
    // A name made through `..` lands at the volume's root.
    receiver.mkdir(Some(root), b"../../made").unwrap();
    assert!(owner.stat(None, b"/work/made").is_ok());
    assert_eq!(owner.stat(None, b"/made").err(), Some(Error::NotFound));
    receiver.chdir(b"/v/sub").unwrap();
    assert_eq!(receiver.getcwd().unwrap(), b"/v/sub");
    assert_eq!(read_all(&mut receiver, b"../../../a").unwrap(), b"A");
    assert_eq!(
        read_all(&mut receiver, b"../../mine/secret").err(),
        Some(Error::NotFound)
    );
    // An absolute path is the receiver's own tree.
    assert_eq!(read_all(&mut receiver, b"/mine/secret").unwrap(), b"M");
    let exdev = Err(Error::CrossDevice);
    assert_eq!(receiver.rename(None, b"/v/a", None, b"/mine/a"), exdev);
    assert_eq!(receiver.rename(None, b"/mine/secret", None, b"/v/s"), exdev);
    assert_eq!(receiver.rename(Some(root), b"a", None, b"/a"), exdev);
    assert_eq!(receiver.rename(None, b"/v", None, b"/w"), exdev);
    assert_eq!(owner.rename(None, b"/work/a", None, b"/a"), exdev);
    assert_eq!(owner.rename(None, b"/secret", None, b"/work/s"), exdev);
    receiver.rename(None, b"/v/a", None, b"/v/sub/a").unwrap();
    assert_eq!(read_all(&mut owner, b"/work/sub/a").unwrap(), b"A");
    // The mount point neither moves nor goes.
    assert_eq!(receiver.unlink(None, b"/v", true), Err(Error::Busy));
    assert_eq!(owner.unlink(None, b"/work", true), Err(Error::Busy));
    // Nothing is mounted inside a view.
    let snap = receiver.snapshot(b"/mine").unwrap();
    assert_eq!(receiver.mount_snapshot(b"/v/m", &snap), Err(Error::Invalid));
    assert_eq!(
        receiver.mount_live(b"/v/m", &volume, true),
        Err(Error::Invalid)
    );
    // Its files are neither mapped nor started, and hold no socket name.
    assert_eq!(receiver.file(fd), Err(Error::NoDevice));
    assert_eq!(receiver.file_at(b"/v/sub/a"), Err(Error::NoDevice));
    assert_eq!(receiver.bind_name(None, b"/v/sock", 4), Err(Error::Perm));
    assert_eq!(receiver.socket_name(None, b"/v/sub/a"), Err(Error::Refused));
}

/// Revoking a view: its mount point reads as an empty directory and what
/// was opened through it fails with `EIO`; the volume closes what this
/// cell held, and the owner keeps its files.
#[test]
fn live_view_revoked() {
    let (mut owner, volume) = shared();
    let held = open_in(&volume);
    let mut receiver = Fs::new();
    receiver.mount_live(b"/v", &volume, true).unwrap();
    let file = receiver.open(None, b"/v/a", RW, 2).unwrap();
    let dir = receiver.open(None, b"/v/sub", DIR, 0).unwrap();
    receiver.chdir(b"/v/sub").unwrap();
    assert_eq!(open_in(&volume), held + 3);
    receiver.unmount(b"/v").unwrap();
    assert_eq!(open_in(&volume), held);
    assert_eq!(names(&mut receiver, b"/v"), list(&[".", ".."]));
    assert_eq!(receiver.getcwd().unwrap(), b"/v");
    let mut buf = [0u8; 1];
    assert_eq!(receiver.read(file, &mut buf, None), Err(Error::Io));
    assert_eq!(receiver.write(file, b"x", None), Err(Error::Io));
    assert_eq!(receiver.fstat(file), Err(Error::Io));
    assert_eq!(receiver.seek(file, 0, Whence::Set), Err(Error::Io));
    assert_eq!(receiver.kind(dir), Err(Error::Io));
    assert_eq!(receiver.read_dir(dir, |_| true), Err(Error::Io));
    assert_eq!(
        receiver.open(Some(dir), b"b", RDONLY, 0).err(),
        Some(Error::Io)
    );
    receiver.close(file).unwrap();
    receiver.close(dir).unwrap();
    assert_eq!(read_all(&mut owner, b"/work/sub/b").unwrap(), b"B");
    assert_eq!(owner.unmount(b"/work"), Err(Error::Busy));
    // The same volume can be granted again.
    receiver.mount_live(b"/v", &volume, false).unwrap();
    assert_eq!(read_all(&mut receiver, b"/v/a").unwrap(), b"A");
    assert!(owner.share(b"/work", lock).unwrap().same(&volume));
    assert_eq!(receiver.share(b"/v", lock).err(), Some(Error::Busy));
}

/// Revoked by its volume, as the kernel revokes a receiver's grant: the
/// owner's own volume stays.
#[test]
fn live_view_revoked_by_volume() {
    let (mut owner, volume) = shared();
    let (_, other) = shared();
    let mut receiver = Fs::new();
    receiver.mount_live(b"/v", &volume, true).unwrap();
    let file = receiver.open(None, b"/v/a", RDONLY, 0).unwrap();
    assert_eq!(receiver.unmount_live(&other), Err(Error::Invalid));
    receiver.unmount_live(&volume).unwrap();
    assert_eq!(names(&mut receiver, b"/v"), list(&[".", ".."]));
    assert_eq!(receiver.kind(file), Err(Error::Io));
    assert_eq!(receiver.unmount_live(&volume), Err(Error::Invalid));
    assert_eq!(owner.unmount_live(&volume), Err(Error::Busy));
    assert_eq!(read_all(&mut owner, b"/work/a").unwrap(), b"A");
}

/// Copies that hold none of their source's grants: the volume it owns is
/// each copy's own, with what was open there, the one it receives is gone,
/// and the source and the other holders go on as they were.
#[test]
fn copies_that_leave_their_views() {
    let (mut source, volume) = shared();
    let (mut other, theirs) = shared();
    source.mount_live(b"/v", &theirs, true).unwrap();
    source.set_limits(16, 3);
    let own = source.open(None, b"/work/a", RW, 2).unwrap();
    let received = source.open(None, b"/v/a", RW, 2).unwrap();
    source.chdir(b"/work/sub").unwrap();
    let held = [&volume, &theirs].map(open_in);
    let holds = source.holds();
    let mut copies: Vec<Fs> = (0..3).map(|_| source.clone()).collect();
    copies.iter_mut().for_each(|c| c.unasked(|_| ()));
    copies.iter_mut().for_each(Fs::leave_views);
    for (i, c) in copies.iter_mut().enumerate() {
        assert_eq!((c.limits(), c.holds()), ((16, 3), holds));
        assert_eq!(c.write(own, &[b'0' + i as u8], Some(0)), Ok(1));
        assert_eq!(c.read(received, &mut [0], None), Err(Error::Io));
        assert_eq!(names(c, b"/v"), list(&[".", ".."]));
        assert_eq!(c.getcwd().unwrap(), b"/work/sub");
        assert_eq!(read_all(c, b"b").unwrap(), b"B");
        write_file(c, b"/work/mine", b"M").unwrap();
    }
    for (i, c) in copies.iter_mut().enumerate() {
        assert_eq!(read_all(c, b"/work/a").unwrap(), [b'0' + i as u8]);
    }
    assert_eq!(read_all(&mut source, b"/work/a").unwrap(), b"A");
    assert!(source.open(None, b"/work/mine", RDONLY, 0).is_err());
    write_file(&mut source, b"/v/new", b"N").unwrap();
    assert_eq!(read_all(&mut other, b"/work/new").unwrap(), b"N");
    drop(copies);
    assert_eq!([&volume, &theirs].map(open_in), held);
}

/// A volume's data and names are charged to its owner, whoever writes
/// them, and its limit (the owner's budget) refuses a receiver's writes
/// with `ENOSPC`.
#[test]
fn live_view_charged_to_the_owner() {
    let (owner, volume) = shared();
    let mut receiver = Fs::new();
    receiver.mount_live(b"/v", &volume, true).unwrap();
    let (mine, theirs) = (receiver.charged(), owner.charged());
    write_file(&mut receiver, b"/v/data", &[7; 8 * BLOCK]).unwrap();
    assert_eq!(receiver.charged(), mine);
    let more = 8 * (BLOCK as u64 + SLOT_COST) + NAME_COST + 4;
    assert_eq!(owner.charged(), theirs + more);
    let outside = (NAME_COST + 4) + (NAME_COST + 6) + BLOCK as u64 + SLOT_COST; // `work`, `secret`
    assert_eq!(volume.charged(), owner.charged() - outside);
    volume.set_limit(volume.charged());
    let fd = receiver.open(None, b"/v/data", RW, 2).unwrap();
    assert_eq!(
        receiver.write(fd, b"x", Some(8 * BLOCK as u64)),
        Err(Error::NoSpace)
    );
    assert_eq!(receiver.write(fd, b"y", Some(5)), Ok(1), "no new block");
    assert_eq!(
        receiver.open(None, b"/v/new", RW, 2).err(),
        Some(Error::NoSpace)
    );
    assert_eq!(receiver.mkdir(None, b"/v/d"), Err(Error::NoSpace));
    receiver.truncate(fd, 0).unwrap();
    assert_eq!(owner.charged(), theirs + NAME_COST + 4);
    assert_eq!(receiver.write(fd, b"z", None), Ok(1), "room again");
}

/// A fork shares the volume and holds descriptors of its own in it, with
/// offsets of its own; a file removed while open stays readable until
/// closed.
#[test]
fn live_view_in_forks() {
    let (mut owner, volume) = shared();
    let held = open_in(&volume);
    let mut receiver = Fs::new();
    receiver.mount_live(b"/v", &volume, true).unwrap();
    let fd = receiver.open(None, b"/v/a", RW, 2).unwrap();
    let mut fork = receiver.clone();
    let mut buf = [0u8; 1];
    assert_eq!(receiver.read(fd, &mut buf, None), Ok(1));
    write_file(&mut fork, b"/v/a", b"XY").unwrap();
    assert_eq!(read_all(&mut receiver, b"/v/a").unwrap(), b"XY");
    assert_eq!(fork.read(fd, &mut buf, None), Ok(1));
    assert_eq!(&buf, b"X", "the fork's offset is its own");
    assert_eq!(open_in(&volume), held + 2);
    owner.unlink(None, b"/work/a", false).unwrap();
    assert_eq!(read_fd(&mut receiver, fd).unwrap(), b"XY");
    let before = volume.charged();
    drop(fork);
    receiver.close(fd).unwrap();
    assert_eq!(open_in(&volume), held);
    assert_eq!(
        volume.charged(),
        before - BLOCK as u64 - SLOT_COST,
        "the file went"
    );
    // A receiver's encoding holds no file of the volume (format version
    // 13): the mount point is empty, and a descriptor through it comes
    // back revoked.
    let fd = receiver.open(None, b"/v/sub/b", RDONLY, 0).unwrap();
    let mut bytes = Vec::new();
    receiver.encode(&mut bytes);
    let mut back = Fs::decode(&bytes).unwrap();
    assert_eq!(names(&mut back, b"/v"), list(&[".", ".."]));
    assert_eq!(back.kind(fd), Err(Error::Io));
    bytes.clear();
    owner.encode(&mut bytes);
    assert_eq!(owner.encoded_len(), bytes.len(), "with the volume it owns");
    Fs::decode(&bytes).expect("consistent");
}

/// An owner with no grant left (design D11, "as built"): it and each of its
/// copies, made before or after, have their own copy of the volume as it
/// was, what they had open there with it (offset, a file removed) and their
/// working directory; a receiver stays on the volume. Shared again, it is a
/// view again, its copies' too.
#[test]
fn live_view_kept_by_its_owners() {
    let (mut owner, volume) = shared();
    let none = open_in(&volume);
    let mut receiver = Fs::new();
    receiver.mount_live(b"/v", &volume, true).unwrap();
    write_file(&mut owner, b"/work/long", b"0123456789").unwrap();
    write_file(&mut owner, b"/work/gone", b"still here").unwrap();
    owner.chdir(b"/work/sub").unwrap();
    let long = owner.open(None, b"/work/long", RW, 2).unwrap();
    let gone = owner.open(None, b"/work/gone", RDONLY, 0).unwrap();
    owner.unlink(None, b"/work/gone", false).unwrap();
    let mut four = [0; 4];
    assert_eq!(owner.read(long, &mut four, None), Ok(4));
    let mut early = owner.clone();
    write_file(&mut early, b"/work/both", b"before").unwrap();
    let charged = owner.charged();
    assert_eq!(open_in(&volume), none + 6, "three each");

    // A fork that changed nothing yet goes on sharing its tables.
    let (mut still, mut last) = (early.clone(), None);
    let old = [&mut owner, &mut early, &mut still]
        .map(|fs| fs.keep_own(&volume, &mut last).expect("an owner"));
    assert!(still.shares_with(&early));
    drop((old, last));
    assert_eq!(open_in(&volume), none, "nothing left open on the volume");
    assert_eq!(
        receiver.keep_own(&volume, &mut None).err(),
        Some(Error::Invalid)
    );
    assert_eq!(
        owner.keep_own(&volume, &mut None).err(),
        Some(Error::Invalid)
    );
    assert_eq!(owner.charged(), charged, "as before");
    let late = owner.clone();
    write_file(&mut receiver, b"/v/a", b"the receiver's").unwrap();

    let mut all = [owner, early, late, still];
    for (i, fs) in all.iter_mut().enumerate() {
        assert_eq!(read_all(fs, b"/work/a").unwrap(), b"A");
        assert_eq!(read_all(fs, b"/work/both").unwrap(), b"before");
        assert_eq!(read_fd(fs, gone).unwrap(), b"still here");
        assert_eq!(fs.getcwd().unwrap(), b"/work/sub");
        assert_eq!(read_all(fs, b"b").unwrap(), b"B");
        assert_eq!(fs.read(long, &mut four, None), Ok(4), "goes on");
        assert_eq!(&four, b"4567");
        let mine = [b'a' + i as u8];
        assert_eq!(fs.write(long, &mine, Some(0)), Ok(1));
        write_file(fs, b"/work/mine", &mine).unwrap();
        assert!(fs.write_cost(long, 1 << 20).0 > 0, "its memory's to pay");
    }
    for (i, fs) in all.iter_mut().enumerate() {
        let mine = [b'a' + i as u8];
        assert_eq!(read_all(fs, b"/work/mine").unwrap(), mine);
        assert_eq!(read_all(fs, b"/work/long").unwrap()[..1], mine);
        // One encoding, and the same files from it.
        let mut bytes = Vec::new();
        fs.encode(&mut bytes);
        let mut back = Fs::decode(&bytes).unwrap();
        back.forget_detached(lock);
        assert_eq!(read_all(&mut back, b"/work/mine").unwrap(), mine);
    }
    assert!(read_all(&mut receiver, b"/v/mine").is_err());

    let [mut owner, ..] = all;
    let volume = owner.share(b"/work", lock).unwrap();
    let mut copy = owner.clone();
    receiver.mount_live(b"/again", &volume, false).unwrap();
    write_file(&mut owner, b"/work/new", b"N").unwrap();
    assert_eq!(read_all(&mut copy, b"/work/new").unwrap(), b"N");
    assert_eq!(read_all(&mut receiver, b"/again/new").unwrap(), b"N");
}

/// What copies share of the volume of a cell that is gone, and of its tables
/// with a snapshot view in them, stays for the last copy too: it copies what
/// it changes.
#[test]
fn held_volumes_stay_while_shared() {
    /// The tables of its volume that others share, and the record of `a`.
    fn inside(fs: &Fs) -> (Weak<Tables>, Weak<Inode>) {
        let mount = fs.views().unwrap().mounts.iter().flatten();
        let volume = &mount.filter_map(|m| m.live.as_ref()).next().unwrap().volume;
        let mut out = None;
        assert!(volume.tree(&mut |t| {
            let shared = t.shared.as_ref().map(Arc::downgrade).unwrap_or_default();
            let a = t.look().lookup(None, b"/a").unwrap();
            let record = t.look().inodes[a as usize].as_ref().unwrap();
            out = Some((shared, Arc::downgrade(record)));
        }));
        out.unwrap()
    }
    let change = |fs: &mut Fs, data: &[u8]| {
        let fd = fs.open(None, b"/work/a", RW, 2).unwrap();
        assert_eq!(fs.write(fd, data, None), Ok(data.len()));
        fs.close(fd).unwrap();
    };
    // What both copies did before the cell ended.
    for before in ["nothing", "a file", "a file in the volume"] {
        for first_does in ["nothing", "changes", "ends"] {
            let (mut source, volume) = shared();
            let data = dataset().snapshot(b"/data").unwrap();
            source.mount_snapshot(b"/v", &data).unwrap();
            drop(source.keep_own(&volume, &mut None).unwrap());
            drop((data, volume));
            let mut copies = [source.clone(), source.clone()];
            for fs in &mut copies {
                match before {
                    "a file" => write_file(fs, b"/new", b"x").unwrap(),
                    "a file in the volume" => write_file(fs, b"/work/new", b"x").unwrap(),
                    _ => {}
                }
            }
            let what = format!("{before} before, the first {first_does}");
            let tables = Arc::downgrade(&source.tables);
            let (mut held, _) = source.leave_shared();
            assert_eq!(tables.strong_count() > 0, before == "nothing", "{what}");
            let [mut first, mut last] = copies;
            let (shared, record) = inside(&last);
            match first_does {
                "changes" => change(&mut first, b"1"),
                "ends" => first = Fs::new(),
                _ => {}
            }
            assert!(held.are_shared(), "{what}");
            change(&mut last, b"2");
            assert!(!inside(&last).1.ptr_eq(&record), "{what}: a copy of it");
            assert!(record.strong_count() > 0, "{what}: which stays");
            let whole = before != "a file in the volume";
            assert_eq!(shared.strong_count() > 0, whole, "{what}: its tables");
            assert_eq!(read_all(&mut last, b"/work/a").unwrap(), b"2");
            assert_eq!(read_all(&mut last, b"/v/sub/note").unwrap(), b"old");
            drop((first, last));
            assert!(!held.are_shared(), "{what}");
            let left = [tables.strong_count(), shared.strong_count()];
            assert_eq!((left, record.strong_count()), ([0, 0], 0), "{what}");
        }
    }
}

/// Format version 13: a snapshot view decodes read-only, as it was
/// mounted, and a fork of the decoded files keeps the mark.
#[test]
fn snapshot_view_encoded_read_only() {
    let owner = dataset();
    let mut receiver = Fs::new();
    receiver
        .mount_snapshot(b"/v", &owner.snapshot(b"/data").unwrap())
        .unwrap();
    let mut bytes = Vec::new();
    receiver.encode(&mut bytes);
    let mut back = Fs::decode(&bytes).unwrap();
    let mut again = Vec::new();
    back.encode(&mut again);
    assert_eq!(again, bytes, "one encoding");
    assert_eq!(read_all(&mut back, b"/v/sub/note").unwrap(), b"old");
    assert_eq!(back.holds(), receiver.holds());
    let ro = Some(Error::ReadOnly);
    assert_eq!(back.open(None, b"/v/new", RW, 2).err(), ro);
    assert_eq!(
        back.rename(None, b"/v/f0", None, b"/f0").err(),
        Some(Error::CrossDevice)
    );
    let mut fork = back.clone();
    assert_eq!(fork.unlink(None, b"/v/f1", false).err(), ro);
    fork.unmount(b"/v").unwrap();
    assert_eq!(names(&mut fork, b"/v"), list(&[".", ".."]));
    assert!(back.detached().is_empty());
}

/// Format version 13: the owner's files hold its volume's, a receiver's
/// only the mount point; decoded, both list their detached points, and
/// attaching the volume again shares it as before, the owner's decoded
/// copy gone, a working directory in it at its root. Not attached, the
/// owner keeps the files as its own.
#[test]
fn live_view_encoded_and_attached() {
    let (mut owner, volume) = shared();
    owner.chdir(b"/work/sub").unwrap();
    let mut receiver = Fs::new();
    receiver.put_file(b"/mine", b"M").unwrap();
    receiver.mount_live(b"/v", &volume, false).unwrap();
    write_file(&mut owner, b"/work/c", b"C").unwrap();
    let file = owner.open(None, b"/work/a", RDONLY, 0).unwrap();
    let (mut o, mut r) = (Vec::new(), Vec::new());
    owner.encode(&mut o);
    receiver.encode(&mut r);
    let mut o2 = Fs::decode(&o).unwrap();
    let mut r2 = Fs::decode(&r).unwrap();
    assert_eq!(o2.detached(), vec![(b"/work".to_vec(), true, true)]);
    assert_eq!(r2.detached(), vec![(b"/v".to_vec(), false, false)]);
    assert!(o2.has_detached() && !owner.has_detached());
    assert_eq!(o2.live_mount(&volume), None);
    assert_eq!(
        (owner.live_mount(&volume), receiver.live_mount(&volume)),
        (Some(0), Some(0))
    );
    // Decoded alone, the owner's files are its own, as charged.
    assert_eq!(o2.charged(), owner.charged());
    assert_eq!(read_all(&mut o2, b"/work/c").unwrap(), b"C");
    assert_eq!(o2.getcwd().unwrap(), b"/work");
    assert_eq!(o2.kind(file), Err(Error::Io));
    assert_eq!(names(&mut r2, b"/v"), list(&[".", ".."]));
    // Attached again: one volume for both.
    let mut o3 = o2.clone();
    o2.attach(0, &volume, true).unwrap();
    r2.attach(0, &volume, true).unwrap();
    assert_eq!(o2.attach(0, &volume, true), Err(Error::Exists));
    assert_eq!(r2.attach(1, &volume, true), Err(Error::Invalid));
    write_file(&mut o2, b"/work/d", b"D").unwrap();
    assert_eq!(read_all(&mut r2, b"/v/d").unwrap(), b"D");
    assert_eq!(read_all(&mut owner, b"/work/d").unwrap(), b"D");
    // A working directory in a live view comes back at its root.
    assert_eq!(o2.getcwd().unwrap(), b"/work");
    assert_eq!(read_all(&mut o2, b"sub/b").unwrap(), b"B");
    assert_eq!(o2.charged(), owner.charged());
    assert_eq!(r2.open(None, b"/v/e", RW, 2).err(), Some(Error::ReadOnly));
    assert_eq!(read_all(&mut r2, b"/mine").unwrap(), b"M");
    // Forgotten: the decoded files stay the owner's own, apart from the
    // volume.
    o3.forget_detached(lock);
    assert!(o3.detached().is_empty() && !o3.has_detached());
    write_file(&mut o3, b"/work/c", b"C3").unwrap();
    assert_eq!(read_all(&mut owner, b"/work/c").unwrap(), b"C");
    let mut b3 = Vec::new();
    o3.encode(&mut b3);
    assert!(Fs::decode(&b3).unwrap().detached().is_empty());
}

/// Format version 13 decoding refuses views out of place: a mount at the
/// root, another's mount point holding files, a view under another.
#[test]
fn forged_view_encodings_refused() {
    let (owner, volume) = shared();
    let mut receiver = Fs::new();
    receiver.mkdir(None, b"/v").unwrap();
    receiver.mkdir(None, b"/v/w").unwrap();
    receiver.mount_live(b"/v/w", &volume, true).unwrap();
    let mut bytes = Vec::new();
    receiver.encode(&mut bytes);
    Fs::decode(&bytes).unwrap();
    // Kind of an inode: after cwd, the count, the slot's present byte.
    let kind_at = |b: &[u8], ino: usize| {
        let mut r = codec::Reader(&b[8..]);
        for _ in 0..ino {
            codec::skip_inode(&mut r, &mut 0).unwrap();
        }
        b.len() - r.0.len() + 1
    };
    let mut root = bytes.clone();
    let at = kind_at(&root, 0);
    root[at] = 5;
    assert!(Fs::decode(&root).is_err(), "the root");
    // `/v` (inode 1) a snapshot view holding the live mount point.
    let mut nested = bytes.clone();
    let at = kind_at(&nested, 1);
    assert_eq!(nested[at], 0);
    nested[at] = 5;
    assert!(Fs::decode(&nested).is_err(), "a view under a view");
    // The owner's mount point holding files, marked another's.
    let mut o = Vec::new();
    owner.encode(&mut o);
    let end = kind_at(&o, 2) - 1; // `/work` is inode 1
    assert_eq!(o[end - 2..end], [1, 2], "write, owner");
    o[end - 1] = 0;
    assert!(Fs::decode(&o).is_err(), "another's mount point with files");
}

/// What can be shared: a directory of the cell's own files, not the root,
/// the kernel's directory or a view, and nothing holding a socket name.
#[test]
fn live_view_refusals() {
    let mut fs = Fs::new();
    fs.put_file(b"/a/f", b"F").unwrap();
    fs.put_file(b"/b/f", b"F").unwrap();
    fs.bind_name(None, b"/b/sock", 9).unwrap();
    fs.rhizo_dir().unwrap();
    assert_eq!(fs.share(b"/", lock).err(), Some(Error::Busy));
    assert_eq!(fs.share(b"/run", lock).err(), Some(Error::Busy));
    assert_eq!(fs.share(b"/a/f", lock).err(), Some(Error::NotDir));
    assert_eq!(fs.share(b"/b", lock).err(), Some(Error::Invalid));
    let snap = fs.snapshot(b"/a").unwrap();
    fs.mount_snapshot(b"/s", &snap).unwrap();
    assert_eq!(fs.share(b"/s", lock).err(), Some(Error::ReadOnly));
    fs.mkdir(None, b"/c").unwrap();
    fs.rename(None, b"/s", None, b"/c/s").unwrap_err();
    let volume = fs.share(b"/a", lock).unwrap();
    fs.mkdir(None, b"/d").unwrap();
    fs.mount_live(b"/d/again", &volume, true).unwrap();
    assert_eq!(fs.share(b"/d", lock).err(), Some(Error::Busy));
    assert_eq!(fs.share(b"/d/again", lock).err(), Some(Error::Busy));
    assert_eq!(fs.share(b"/a/sub", lock).err(), Some(Error::Busy));
    assert_eq!(read_all(&mut fs, b"/d/again/f").unwrap(), b"F");
}

#[derive(Debug, Clone)]
enum Op {
    Read(Vec<u8>),
    Write(Vec<u8>),
    Mkdir(Vec<u8>),
    Unlink(Vec<u8>, bool),
    Rename(Vec<u8>, Vec<u8>),
    Stat(Vec<u8>),
    Chdir(Vec<u8>),
    List(Vec<u8>),
    /// Further paths from the view's root descriptor (`true`) or from the
    /// working directory.
    Base(bool),
}

/// A relative path whose names are those of the volume and of both trees
/// around it.
fn relative() -> impl Strategy<Value = Vec<u8>> {
    let part = prop::sample::select(vec![
        ".", "..", "a", "d", "sub", "secret", "mine", "v", "work", "x",
    ]);
    prop::collection::vec(part, 1..6).prop_map(|p| p.join("/").into_bytes())
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        relative().prop_map(Op::Read),
        relative().prop_map(Op::Write),
        relative().prop_map(Op::Mkdir),
        (relative(), any::<bool>()).prop_map(|(p, d)| Op::Unlink(p, d)),
        (relative(), relative()).prop_map(|(a, b)| Op::Rename(a, b)),
        relative().prop_map(Op::Stat),
        relative().prop_map(Op::Chdir),
        relative().prop_map(Op::List),
        any::<bool>().prop_map(Op::Base),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// No path from inside a live view reaches outside its volume: after
    /// any operations on paths relative to the view's root or to a working
    /// directory in it, both cells' other files are as they were, every
    /// file read or listed is the volume's, and the owner sees every
    /// change at once.
    #[test]
    fn live_view_no_path_reaches_outside(ops in prop::collection::vec(op(), 1..40)) {
        let (mut owner, volume) = shared();
        let mut receiver = Fs::new();
        receiver.put_file(b"/mine", b"M").unwrap();
        receiver.mount_live(b"/v", &volume, true).unwrap();
        receiver.chdir(b"/v").unwrap();
        let root = receiver.open(None, b"/v", DIR, 0).unwrap();
        let mut base = Some(root);
        for op in ops {
            match op {
                Op::Read(p) => {
                    if let Ok(fd) = receiver.open(base, &p, RDONLY, 0) {
                        if let Ok(bytes) = read_fd(&mut receiver, fd) {
                            prop_assert!(bytes != b"S" && bytes != b"M");
                        }
                        receiver.close(fd).unwrap();
                    }
                }
                Op::Write(p) => {
                    if let Ok(fd) = receiver.open(base, &p, RW, 2) {
                        receiver.write(fd, b"W", None).unwrap();
                        receiver.close(fd).unwrap();
                    }
                }
                Op::Mkdir(p) => {
                    let _ = receiver.mkdir(base, &p);
                }
                Op::Unlink(p, dir) => {
                    let _ = receiver.unlink(base, &p, dir);
                }
                Op::Rename(a, b) => {
                    let _ = receiver.rename(base, &a, base, &b);
                }
                Op::Stat(p) => {
                    if let Ok(stat) = receiver.stat(base, &p) {
                        prop_assert_eq!(stat.ino >> 32, 2, "an inode of the volume");
                    }
                }
                Op::Chdir(p) => {
                    if base.is_none() {
                        let _ = receiver.chdir(&p);
                    }
                    prop_assert!(receiver.getcwd().unwrap().starts_with(b"/v"));
                }
                Op::List(p) => {
                    if let Ok(fd) = receiver.open(base, &p, DIR, 0) {
                        let mut inos = Vec::new();
                        receiver.read_dir(fd, |e| { inos.push(e.ino); true }).unwrap();
                        prop_assert!(inos.iter().all(|i| i >> 32 == 2));
                        receiver.close(fd).unwrap();
                    }
                }
                Op::Base(from_root) => base = from_root.then_some(root),
            }
            prop_assert_eq!(read_all(&mut owner, b"/secret").unwrap(), b"S");
            prop_assert_eq!(names(&mut owner, b"/"), list(&[".", "..", "dev", "secret", "work"]));
            prop_assert_eq!(read_all(&mut receiver, b"/mine").unwrap(), b"M");
            prop_assert_eq!(names(&mut receiver, b"/"), list(&[".", "..", "dev", "mine", "v"]));
            prop_assert_eq!(names(&mut owner, b"/work"), names(&mut receiver, b"/v"));
        }
    }
}

/// A file removed from a volume while a cell has it open is not in its
/// owner's snapshot: there without a name, the snapshot was refused.
#[test]
fn live_view_removed_open_files_are_not_encoded() {
    let (mut owner, _) = shared();
    write_file(&mut owner, b"/work/gone", b"x").unwrap();
    owner.open(None, b"/work/gone", RDONLY, 0).unwrap();
    owner.unlink(None, b"/work/gone", false).unwrap();
    let mut bytes = Vec::new();
    owner.encode(&mut bytes);
    let mut back = Fs::decode(&bytes).expect("consistent");
    assert_eq!(names(&mut back, b"/work"), list(&[".", "..", "a", "sub"]));
    assert_eq!(read_all(&mut back, b"/work/a").unwrap(), b"A");
    assert_eq!(back.data_bytes(), 3 * BLOCK as u64, "a, sub/b and secret");
}

/// A volume's directory its owner removed while another cell has it open
/// takes no name from that cell, and the owner's snapshot loads without it.
#[test]
fn live_view_removed_directories_take_no_names() {
    let (mut owner, volume) = shared();
    let mut receiver = Fs::new();
    receiver.mount_live(b"/v", &volume, true).unwrap();
    write_file(&mut receiver, b"/v/f", b"x").unwrap();
    receiver.mkdir(None, b"/v/d").unwrap();
    receiver.mkdir(None, b"/v/e").unwrap();
    let gone = Some(receiver.open(None, b"/v/d", DIR, 0).unwrap());
    owner.unlink(None, b"/work/d", true).unwrap();
    let refused = Err(Error::NotFound);
    assert_eq!(receiver.open(gone, b"new", RW, 2), Err(Error::NotFound));
    assert_eq!(receiver.mkdir(gone, b"new"), refused);
    assert_eq!(receiver.rename(None, b"/v/f", gone, b"f"), refused);
    assert_eq!(receiver.rename(None, b"/v/e", gone, b"e"), refused);
    let mut bytes = Vec::new();
    owner.encode(&mut bytes);
    let mut back = Fs::decode(&bytes).expect("consistent");
    let kept = list(&[".", "..", "a", "e", "f", "sub"]);
    assert_eq!(names(&mut back, b"/work"), kept, "nothing moved");
    assert_eq!(read_all(&mut back, b"/work/f").unwrap(), b"x");
}

/// The slots of a volume's tables listed as free, and those that are; and
/// the descriptions counted on each file, and those open on it.
fn opened(volume: &Volume) -> [(Vec<u32>, Vec<u32>); 3] {
    fn holes<T>(slots: &[Option<T>]) -> Vec<u32> {
        let empty = slots.iter().enumerate().filter(|s| s.1.is_none());
        empty.map(|(i, _)| i as u32).collect()
    }
    volume.with(|t| {
        let mut o = t.opened.as_deref().cloned().expect("a volume's");
        o.free_fds.sort_unstable();
        o.free_descs.sort_unstable();
        o.on.resize(t.inodes.len(), 0);
        let mut on = vec![0; t.inodes.len()];
        for desc in t.descs.iter().flatten() {
            if let Target::Inode(ino) = desc.target {
                on[ino as usize] += 1;
            }
        }
        [
            (o.free_fds, holes(&t.own.fds)),
            (o.free_descs, holes(&t.descs)),
            (o.on, on),
        ]
    })
}

proptest! {
    /// Cells open files on a volume, close them, fork and end, and its owner
    /// removes files, in any order (issues #621, #650): each descriptor stays
    /// on its own file, each slot of the volume's tables is in use or listed
    /// as free, once, and a removed file goes once nothing has it open.
    #[test]
    fn a_volume_keeps_track_of_what_is_open(
        ops in prop::collection::vec((0u8..7, any::<usize>(), any::<usize>()), 1..120),
    ) {
        let mut owner = dataset();
        let volume = owner.share(b"/data", lock).unwrap();
        let cell = || {
            let mut fs = Fs::new();
            fs.mount_live(b"/v", &volume, false).unwrap();
            (fs, Vec::<(Fd, u8)>::new())
        };
        let mut cells = vec![cell()];
        let mut removed = [false; 16];
        for (op, a, b) in ops {
            let n = cells.len();
            let (fs, open) = &mut cells[a % n];
            match op {
                0..=2 => {
                    let file = (b % 16) as u8;
                    let name = format!("/v/f{file}");
                    let fd = fs.open(None, name.as_bytes(), OpenFlags::default(), 0);
                    prop_assert_eq!(fd.is_err(), removed[file as usize]);
                    open.extend(fd.map(|fd| (fd, file)));
                }
                3 if !open.is_empty() => {
                    let (fd, _) = open.swap_remove(b % open.len());
                    fs.close(fd).unwrap();
                }
                4 => {
                    let copy = (fs.clone(), open.clone());
                    cells.push(copy);
                }
                5 => {
                    cells.swap_remove(a % n);
                    if n == 1 {
                        cells.push(cell());
                    }
                }
                6 => {
                    let name = format!("/data/f{}", b % 16);
                    let gone = owner.unlink(None, name.as_bytes(), false).is_err();
                    prop_assert_eq!(gone, removed[b % 16]);
                    removed[b % 16] = true;
                }
                _ => {}
            }
            for (fs, open) in &mut cells {
                for &(fd, file) in open.iter() {
                    let mut byte = [0xff];
                    prop_assert_eq!(fs.read(fd, &mut byte, Some(0)), Ok(1));
                    prop_assert_eq!(byte, [file]);
                }
            }
            for (kept, found) in opened(&volume) {
                prop_assert_eq!(kept, found);
            }
            let held = |f: &u8| !removed[*f as usize] || cells.iter().any(|c| c.1.iter().any(|o| o.1 == *f));
            let files = volume.with(|t| t.inodes.iter().flatten().filter(|i| matches!(i.node, Node::File(_))).count());
            prop_assert_eq!(files, 1 + (0..16).filter(held).count());
        }
    }
}

/// Change `finite-default-limits`: of a file in a live view, a write and a
/// cut inside a block tell that others hold it, and what is dropped then is
/// kept, for the owner of the volume; until nobody else holds it.
#[test]
fn data_others_hold_is_told_through_a_live_view() {
    const B: u64 = BLOCK as u64;
    let mut owner = Fs::new();
    owner.mkdir(None, b"/work").unwrap();
    owner.put_file(b"/work/f", &[1; 3 * BLOCK]).unwrap();
    let volume = owner.share(b"/work", lock).unwrap();
    let rw = OpenFlags {
        read: true,
        write: true,
        ..OpenFlags::default()
    };
    let fd = owner.open(None, b"/work/f", rw, 2).unwrap();
    assert_eq!(owner.write_cost(fd, 0), (0, false));
    assert!(!owner.truncate_cost(fd, B + 1).1);

    let held = volume.snapshot().unwrap();
    assert_eq!(owner.write_cost(fd, 0), (0, true));
    assert!(owner.truncate_cost(fd, B + 1).1);
    assert!(!owner.truncate_cost(fd, B).1, "only drops blocks");
    owner.write(fd, &[2; BLOCK], Some(0)).unwrap();
    assert_eq!(owner.write_cost(fd, 0), (0, false), "its own now");
    owner.truncate(fd, 0).unwrap();
    assert_eq!(owner.kept(), 2 * B);

    drop(held);
    owner.write(fd, &[3; BLOCK], Some(0)).unwrap();
    owner.truncate(fd, 0).unwrap();
    assert_eq!(owner.kept(), 2 * B, "given back");
}
