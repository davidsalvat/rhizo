use super::*;
use proptest::prelude::*;
use std::collections::BTreeMap as Map;

pub(crate) const RW: OpenFlags = OpenFlags {
    read: true,
    write: true,
    create: true,
    exclusive: false,
    truncate: false,
    append: false,
    directory: false,
    nofollow: false,
};
pub(crate) const RDONLY: OpenFlags = OpenFlags {
    read: true,
    write: false,
    create: false,
    exclusive: false,
    truncate: false,
    append: false,
    directory: false,
    nofollow: false,
};

pub(crate) fn read_all(fs: &mut Fs, path: &[u8]) -> Result<Vec<u8>> {
    let fd = fs.open(None, path, RDONLY, 0)?;
    let mut out = Vec::new();
    let mut buf = [0u8; 1000];
    loop {
        let n = fs.read(fd, &mut buf, None)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    fs.close(fd)?;
    Ok(out)
}

pub(crate) fn names(fs: &mut Fs, path: &[u8]) -> Vec<Vec<u8>> {
    let dir = OpenFlags {
        directory: true,
        ..RDONLY
    };
    let fd = fs.open(None, path, dir, 0).unwrap();
    let mut out = Vec::new();
    fs.read_dir(fd, |e| {
        out.push(e.name.clone());
        true
    })
    .unwrap();
    fs.close(fd).unwrap();
    out
}

/// A page's name keeps its key taken without holding its bytes: whatever
/// the files write next, no block of theirs has that key.
#[test]
fn a_page_name_keeps_the_key_taken() {
    let mut fs = Fs::new();
    fs.put_file(b"/f", &[1u8; 100]).unwrap();
    let (ino, _) = fs.file_at(b"/f").unwrap();
    let page = fs.page(ino, 0).unwrap();
    let (key, _name) = (page.key(), page.name().unwrap());
    drop(page);
    let fork = fs.clone();
    let fd = fs.open(None, b"/f", RW, 2).unwrap();
    fs.write(fd, b"!", Some(0)).unwrap();
    drop(fork);
    assert_ne!(fs.page(ino, 0).unwrap().key(), key);
    // Changed by the only file that holds it, with only the name left.
    let (key, _name) = {
        let page = fs.page(ino, 0).unwrap();
        (page.key(), page.name().unwrap())
    };
    fs.write(fd, b"?", Some(0)).unwrap();
    let page = fs.page(ino, 0).unwrap();
    assert_ne!(page.key(), key, "other bytes, another key");
    assert_eq!(page.bytes()[..2], [b'?', 1]);
    assert!(fs.page(ino, 1).unwrap().name().is_none(), "no block");
}

/// A page of a file names its bytes for as long as it is held: a later
/// write to the file goes to a copy, and the page keeps what it held.
#[test]
fn pages_name_their_bytes_while_held() {
    let mut fs = Fs::new();
    let mut data = vec![7u8; BLOCK + 100];
    data[BLOCK] = 1;
    fs.put_file(b"/lib/a.so", &data).unwrap();
    let (ino, size) = fs.file_at(b"/lib/a.so").unwrap();
    assert_eq!(size, BLOCK as u64 + 100);
    let first = fs.page(ino, 0).unwrap();
    let last = fs.page(ino, 1).unwrap();
    assert_eq!(first.bytes(), &data[..BLOCK]);
    assert_eq!(last.bytes(), &data[BLOCK..], "only the file's bytes");
    assert_eq!(fs.page(ino, 2).unwrap().key(), None, "past the end");
    assert!(fs.page(ino, 2).unwrap().bytes().is_empty());
    assert_eq!(first.key(), fs.page(ino, 0).unwrap().key(), "same block");
    assert_ne!(first.key(), last.key());

    // A fork shares the block, so the same key; a write copies it.
    let fork = fs.clone();
    assert_eq!(fork.page(ino, 1).unwrap().key(), last.key());
    let fd = fs.open(None, b"/lib/a.so", RW, 2).unwrap();
    fs.write(fd, b"new", Some(BLOCK as u64)).unwrap();
    assert_eq!(last.bytes(), &data[BLOCK..], "the held page is unchanged");
    let now = fs.page(ino, 1).unwrap();
    assert_eq!(&now.bytes()[..3], b"new");
    assert_ne!(now.key(), last.key());
    assert_eq!(fs.file(fd).unwrap(), (ino, size));

    // A shorter file: other length, other key.
    fs.truncate(fd, BLOCK as u64 + 3).unwrap();
    assert_eq!(fs.page(ino, 1).unwrap().bytes(), b"new");
    assert_ne!(fs.page(ino, 1).unwrap().key(), now.key());

    // A hole has no data.
    fs.put_file(b"/sparse", b"").unwrap();
    let fd = fs.open(None, b"/sparse", RW, 2).unwrap();
    fs.write(fd, b"x", Some(3 * BLOCK as u64)).unwrap();
    let (sparse, _) = fs.file(fd).unwrap();
    assert_eq!(fs.page(sparse, 1).unwrap().key(), None);
    assert_eq!(fs.page(sparse, 3).unwrap().bytes(), b"x");

    assert_eq!(fs.file_at(b"/lib").unwrap_err(), Error::IsDir);
    assert_eq!(fs.file_at(b"/nope").unwrap_err(), Error::NotFound);
    assert_eq!(
        fs.page(0, 0).unwrap_err(),
        Error::BadFd,
        "the root is no file"
    );
    assert_eq!(fs.file(0).unwrap_err(), Error::Invalid, "the console");
}

/// Design D21 of `add-cell-hierarchy`: files the host publishes are
/// public in every copy given them, until a cell writes or truncates its
/// own (in that cell only); new files, and files read back from bytes, are
/// never public.
#[test]
fn published_files_stay_public_until_written() {
    let public = |fs: &Fs, path: &[u8]| {
        let (ino, _) = fs.file_at(path).unwrap();
        fs.page(ino, 0).unwrap().is_public()
    };
    let mut set = Fs::new();
    for path in [&b"/lib/a.so"[..], b"/lib/b.so", b"/lib/c.so", b"/app"] {
        set.put_file(path, &[1u8; 100]).unwrap();
    }
    assert!(!public(&set, b"/lib/a.so"), "private until published");
    set.publish();
    let listed: Vec<u64> = set.files().map(|(_, size)| size).collect();
    assert_eq!(listed, [100; 4], "every regular file, no directory");
    let mut cell = set.clone();
    assert!(public(&cell, b"/lib/a.so") && public(&cell, b"/app"));
    let fd = cell.open(None, b"/lib/a.so", RW, 2).unwrap();
    cell.write(fd, b"!", Some(50)).unwrap();
    assert!(!public(&cell, b"/lib/a.so"), "written");
    assert!(
        public(&set, b"/lib/a.so"),
        "the set's own file stays public"
    );
    let fd = cell.open(None, b"/lib/b.so", RW, 2).unwrap();
    cell.truncate(fd, 100).unwrap();
    assert!(!public(&cell, b"/lib/b.so"), "truncated, even to its size");
    let trunc = OpenFlags {
        write: true,
        truncate: true,
        ..OpenFlags::default()
    };
    cell.open(None, b"/lib/c.so", trunc, 2).unwrap();
    cell.put_file(b"/lib/c.so", &[1u8; 100]).unwrap();
    assert!(!public(&cell, b"/lib/c.so"), "emptied and written again");
    cell.rename(None, b"/app", None, b"/moved").unwrap();
    assert!(public(&cell, b"/moved"), "a name change keeps the contents");
    let mut bytes = Vec::new();
    set.encode(&mut bytes);
    let decoded = Fs::decode(&bytes).unwrap();
    assert!(!public(&decoded, b"/lib/a.so"), "bytes hold no publication");
}

#[test]
fn console_is_open_and_lowest_fd_is_reused() {
    let mut fs = Fs::new();
    for fd in 0..3 {
        assert_eq!(fs.kind(fd), Ok(Kind::Console));
    }
    assert_eq!(fs.open(None, b"/a", RW, 2), Ok(3));
    assert_eq!(fs.open(None, b"/b", RW, 2), Ok(4));
    fs.close(3).unwrap();
    assert_eq!(fs.open(None, b"a", RW, 2), Ok(3));
    assert_eq!(fs.close(9), Err(Error::BadFd));
    for past in [Fd::MAX, 1 << 31, FD_MAX as Fd] {
        assert_eq!(fs.kind(past), Err(Error::BadFd));
        assert_eq!(fs.close(past), Err(Error::BadFd));
        assert_eq!(fs.dup(past, 0, false, false), Err(Error::BadFd));
        assert_eq!(fs.cloexec(past, None), Err(Error::BadFd));
    }
}

#[test]
fn write_read_seek_and_holes() {
    let mut fs = Fs::new();
    let fd = fs.open(None, b"/f", RW, 2).unwrap();
    assert_eq!(fs.write(fd, b"hello", None), Ok(5));
    assert_eq!(fs.write(fd, b"!", Some(10_000)), Ok(1));
    assert_eq!(fs.fstat(fd).unwrap().unwrap().size, 10_001);
    assert_eq!(fs.seek(fd, 0, Whence::Set), Ok(0));
    let mut buf = vec![7u8; 20_000];
    assert_eq!(fs.read(fd, &mut buf, None), Ok(10_001));
    assert_eq!(&buf[..5], b"hello");
    assert!(buf[5..10_000].iter().all(|&b| b == 0), "holes read as zero");
    assert_eq!(buf[10_000], b'!');
    assert_eq!(fs.read(fd, &mut buf, None), Ok(0));
    assert_eq!(fs.seek(fd, -1, Whence::End), Ok(10_000));
    assert_eq!(fs.seek(fd, -20_000, Whence::Current), Err(Error::Invalid));
    // A zero-length write past the end does not grow the file.
    assert_eq!(fs.write(fd, b"", Some(1 << 20)), Ok(0));
    assert_eq!(fs.stat(None, b"/f").unwrap().size, 10_001);
}

#[test]
fn block_pieces_and_failed_fills() {
    let mut fs = Fs::new();
    let fd = fs.open(None, b"/f", RW, 2).unwrap();
    // A piece never crosses a block.
    assert_eq!(
        fs.write_with(fd, 4000, 500, |d| {
            d.fill(7);
            true
        }),
        Ok(Some(96))
    );
    assert_eq!(fs.stat(None, b"/f").unwrap().size, 4096);
    // A refused fill changes nothing: no size, no block, no data counted.
    let used = fs.data_bytes();
    assert_eq!(fs.write_with(fd, 3 * BLOCK as u64, 10, |_| false), Ok(None));
    assert_eq!(fs.stat(None, b"/f").unwrap().size, 4096);
    assert_eq!(fs.data_bytes(), used);
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    Fs::decode(&bytes).expect("still consistent");
    // Reads stop at the block and at the end; holes read as zeros.
    fs.write(fd, b"!", Some(9000)).unwrap();
    let mut seen = Vec::new();
    assert_eq!(
        fs.read_with(fd, 4090, 100, |s| {
            seen.extend_from_slice(s);
            true
        }),
        Ok(Some(6))
    );
    assert_eq!(seen, [7; 6], "up to the end of the block");
    assert_eq!(
        fs.read_with(fd, 8999, 100, |s| s == [0, b'!']),
        Ok(Some(2)),
        "a hole, then data"
    );
    assert_eq!(
        fs.read_with(fd, 9001, 100, |_| true),
        Ok(Some(0)),
        "end of file"
    );
    assert_eq!(fs.read_with(fd, 0, 10, |_| false), Ok(None));
    assert_eq!(
        fs.read_position(fd, None),
        Ok(0),
        "explicit positions move no offset"
    );
}

#[test]
fn truncate_zeroes_what_it_cuts() {
    let mut fs = Fs::new();
    fs.put_file(b"/f", &[1u8; 5000]).unwrap();
    let fd = fs.open(None, b"/f", RW, 2).unwrap();
    fs.truncate(fd, 4100).unwrap();
    fs.truncate(fd, 6000).unwrap();
    let data = read_all(&mut fs, b"/f").unwrap();
    assert_eq!(data.len(), 6000);
    assert!(data[..4100].iter().all(|&b| b == 1));
    assert!(data[4100..].iter().all(|&b| b == 0));
}

#[test]
fn open_flags_follow_linux() {
    let mut fs = Fs::new();
    let excl = OpenFlags {
        exclusive: true,
        ..RW
    };
    assert_eq!(fs.open(None, b"/x", excl, 2), Ok(3));
    assert_eq!(fs.open(None, b"/x", excl, 2), Err(Error::Exists));
    assert_eq!(fs.open(None, b"/nope", RDONLY, 0), Err(Error::NotFound));
    assert_eq!(fs.open(None, b"/x/y", RW, 2), Err(Error::NotDir));
    assert_eq!(fs.open(None, b"/", RW, 2), Err(Error::IsDir));
    let dir = OpenFlags {
        directory: true,
        ..RDONLY
    };
    assert_eq!(fs.open(None, b"/x", dir, 0), Err(Error::NotDir));
    let long = vec![b'a'; NAME_MAX + 1];
    assert_eq!(fs.open(None, &long, RW, 2), Err(Error::NameTooLong));
    // Write-only descriptors cannot read, read-only ones cannot write.
    let ro = fs.open(None, b"/x", RDONLY, 0).unwrap();
    assert_eq!(fs.write(ro, b"a", None), Err(Error::BadFd));
    fs.write(3, b"abc", None).unwrap();
    let app = OpenFlags { append: true, ..RW };
    let a = fs.open(None, b"/x", app, 2 | O_APPEND_FLAG).unwrap();
    fs.write(a, b"de", None).unwrap();
    let trunc = OpenFlags {
        truncate: true,
        ..RW
    };
    assert_eq!(read_all(&mut fs, b"/x").unwrap(), b"abcde");
    let t = fs.open(None, b"/x", trunc, 2).unwrap();
    fs.close(t).unwrap();
    assert_eq!(read_all(&mut fs, b"/x").unwrap(), b"");
}

/// A file of data no name refers to (design D22 of `add-cell-hierarchy`):
/// read only, its bytes read back, nothing listed, and its block gone once
/// it is closed.
#[test]
fn unnamed_data_reads_back_and_goes_on_close() {
    let mut fs = Fs::new();
    let fd = fs.open_data(&7u64.to_le_bytes(), 0).unwrap();
    assert_eq!(fs.data_bytes(), BLOCK as u64);
    let st = fs.fstat(fd).unwrap().unwrap();
    assert_eq!((st.kind, st.links, st.size), (Kind::File, 0, 8));
    let mut buf = [0u8; 16];
    assert_eq!(fs.read(fd, &mut buf, None), Ok(8));
    assert_eq!(buf[..8], 7u64.to_le_bytes());
    assert_eq!(fs.read(fd, &mut buf, None), Ok(0));
    assert_eq!(fs.write(fd, b"x", Some(0)), Err(Error::BadFd));
    assert_eq!(names(&mut fs, b"/"), [&b"."[..], b"..", b"dev"]);
    fs.close(fd).unwrap();
    assert_eq!(fs.data_bytes(), 0);
}

#[test]
fn directories_paths_and_cwd() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/a").unwrap();
    fs.mkdir(None, b"a/b").unwrap();
    assert_eq!(fs.mkdir(None, b"/a"), Err(Error::Exists));
    assert_eq!(fs.mkdir(None, b"/q/r"), Err(Error::NotFound));
    fs.chdir(b"/a/b").unwrap();
    assert_eq!(fs.getcwd().unwrap(), b"/a/b");
    fs.put_file(b"/a/b/f", b"x").unwrap();
    assert_eq!(read_all(&mut fs, b"f").unwrap(), b"x");
    assert_eq!(read_all(&mut fs, b"../b/./f").unwrap(), b"x");
    assert_eq!(fs.stat(None, b"/a").unwrap().links, 3);
    assert_eq!(fs.stat(None, b"f/").map(|_| ()), Err(Error::NotDir));
    // Relative to a directory descriptor.
    let dir = OpenFlags {
        directory: true,
        ..RDONLY
    };
    let a = fs.open(None, b"/a", dir, 0).unwrap();
    assert_eq!(fs.stat(Some(a), b"b/f").unwrap().size, 1);
    let file = fs.open(None, b"f", RDONLY, 0).unwrap();
    assert_eq!(fs.stat(Some(file), b"x").map(|_| ()), Err(Error::NotDir));
    fs.chdir(b"/..").unwrap();
    assert_eq!(fs.getcwd().unwrap(), b"/");
    assert_eq!(names(&mut fs, b"/a"), [&b"."[..], b"..", b"b"]);
}

#[test]
fn unlink_rmdir_and_open_files() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/d").unwrap();
    fs.put_file(b"/d/f", b"data").unwrap();
    assert_eq!(fs.unlink(None, b"/d", true), Err(Error::NotEmpty));
    assert_eq!(fs.unlink(None, b"/d", false), Err(Error::IsDir));
    assert_eq!(fs.unlink(None, b"/d/f", true), Err(Error::NotDir));
    let fd = fs.open(None, b"/d/f", RDONLY, 0).unwrap();
    fs.unlink(None, b"/d/f", false).unwrap();
    assert_eq!(fs.stat(None, b"/d/f").map(|_| ()), Err(Error::NotFound));
    let mut buf = [0u8; 8];
    assert_eq!(fs.read(fd, &mut buf, None), Ok(4), "data lives while open");
    assert_eq!(fs.fstat(fd).unwrap().unwrap().links, 0);
    let mut copy = Vec::new();
    fs.encode(&mut copy);
    assert_eq!(fs.encoded_len(), copy.len());
    Fs::decode(&copy).expect("an open unlinked file encodes");
    fs.close(fd).unwrap();
    assert!(fs.inodes.iter().filter(|i| i.is_some()).count() == 2);
    fs.unlink(None, b"/d", true).unwrap();
    assert_eq!(fs.data_bytes(), 0);
}

#[test]
fn file_data_is_limited_per_cell() {
    let mut fs = Fs::new();
    let fd = fs.open(None, b"/f", RW, 2).unwrap();
    assert_eq!(fs.write(fd, b"x", Some(DATA_MAX)), Err(Error::TooBig));
    assert_eq!(fs.truncate(fd, DATA_MAX + 1), Err(Error::TooBig));
    let chunk = vec![1u8; 1 << 20];
    for i in 0..DATA_MAX / (1 << 20) {
        assert_eq!(fs.write(fd, &chunk, Some(i << 20)), Ok(chunk.len()));
    }
    assert_eq!(fs.data_bytes(), DATA_MAX);
    let other = fs.open(None, b"/g", RW, 2).unwrap();
    assert_eq!(fs.write(other, b"y", None), Err(Error::NoSpace));
    fs.truncate(fd, 4096).unwrap();
    assert_eq!(fs.data_bytes(), 4096);
    assert_eq!(fs.write(other, b"y", None), Ok(1));
    fs.close(fd).unwrap();
    fs.unlink(None, b"/f", false).unwrap();
    assert_eq!(fs.data_bytes(), 4096);
    let trunc = OpenFlags {
        truncate: true,
        ..RW
    };
    let g = fs.open(None, b"/g", trunc, 2).unwrap();
    fs.close(g).unwrap();
    assert_eq!(fs.data_bytes(), 0);
}

/// Spec `linux-abi`, "A path too long to give": the longest path is given,
/// and one a byte longer is refused, in a live view too.
#[test]
fn the_longest_working_path_is_given() {
    for viewed in [false, true] {
        let mut fs = Fs::new();
        fs.mkdir(None, b"/vv").unwrap();
        fs.chdir(b"/vv").unwrap();
        let name = [b'd'; NAME_MAX];
        for _ in 0..15 {
            fs.mkdir(None, &name).unwrap();
            fs.chdir(&name).unwrap();
        }
        let left = PATH_MAX - 1 - fs.getcwd().unwrap().len();
        for n in [left - 1, left] {
            fs.mkdir(None, &name[..n]).unwrap();
        }
        if viewed {
            let lock = |t| Box::new(std::sync::Mutex::new(Tree::new(t))) as Box<dyn Lock>;
            fs.share(b"/vv", lock).unwrap();
        }
        fs.chdir(&name[..left - 1]).unwrap();
        let longest = fs.getcwd().unwrap();
        assert_eq!(longest.len(), PATH_MAX - 1);
        assert_eq!(
            fs.stat(None, b".").unwrap(),
            fs.stat(None, &longest).unwrap()
        );
        fs.chdir(b"..").unwrap();
        fs.chdir(&name[..left]).unwrap();
        assert_eq!(fs.getcwd(), Err(Error::NameTooLong));
    }
}

/// A cell cannot nest or multiply names without bound (spec `isolation`):
/// past `INODES_MAX` files and directories, creating fails with `ENOSPC`,
/// and removing one makes room again.
#[test]
fn files_and_directories_are_limited_per_cell() {
    let mut fs = Fs::new();
    let name = [b'd'; NAME_MAX];
    for _ in 1..INODES_MAX / 2 {
        fs.mkdir(None, &name).unwrap();
        fs.chdir(&name).unwrap();
    }
    for i in 0..=INODES_MAX / 2 {
        let file = format!("f{i}");
        match fs.open(None, file.as_bytes(), RW, 2) {
            Ok(fd) => fs.close(fd).unwrap(),
            Err(e) => {
                assert_eq!(e, Error::NoSpace);
                assert_eq!(e.errno(), 28);
                assert_eq!(fs.mkdir(None, b"one more"), Err(Error::NoSpace));
                fs.unlink(None, b"f0", false).unwrap();
                fs.mkdir(None, b"one more").unwrap();
                assert_eq!(fs.getcwd(), Err(Error::NameTooLong));
                return;
            }
        }
    }
    panic!("no limit on files");
}

#[test]
fn rename_replaces_and_refuses_cycles() {
    let mut fs = Fs::new();
    fs.put_file(b"/a", b"A").unwrap();
    fs.put_file(b"/b", b"B").unwrap();
    fs.rename(None, b"/a", None, b"/b").unwrap();
    assert_eq!(read_all(&mut fs, b"/b").unwrap(), b"A");
    assert_eq!(fs.stat(None, b"/a").map(|_| ()), Err(Error::NotFound));
    fs.mkdir(None, b"/d").unwrap();
    fs.mkdir(None, b"/d/e").unwrap();
    assert_eq!(fs.rename(None, b"/d", None, b"/d/e/x"), Err(Error::Invalid));
    assert_eq!(fs.rename(None, b"/b", None, b"/d"), Err(Error::IsDir));
    assert_eq!(fs.rename(None, b"/d", None, b"/b"), Err(Error::NotDir));
    fs.rename(None, b"/d/e", None, b"/e").unwrap();
    fs.chdir(b"/e").unwrap();
    assert_eq!(fs.getcwd().unwrap(), b"/e");
    assert_eq!(fs.stat(None, b"..").unwrap().links, 5);
}

#[test]
fn dup_shares_the_offset() {
    let mut fs = Fs::new();
    let fd = fs.open(None, b"/f", RW, 2).unwrap();
    let copy = fs.dup(fd, 0, false, false).unwrap();
    assert_eq!(copy, 4);
    fs.write(fd, b"ab", None).unwrap();
    fs.write(copy, b"cd", None).unwrap();
    assert_eq!(read_all(&mut fs, b"/f").unwrap(), b"abcd");
    assert_eq!(fs.dup(fd, 1, true, true), Ok(1), "dup2 over the console");
    assert_eq!(fs.kind(1), Ok(Kind::File));
    assert_eq!(fs.cloexec(1, None), Ok(true));
    assert_eq!(fs.dup(fd, 2000, true, false), Err(Error::BadFd));
    fs.close(fd).unwrap();
    fs.close(copy).unwrap();
    fs.write(1, b"e", None).unwrap();
    assert_eq!(read_all(&mut fs, b"/f").unwrap(), b"abcde");
    fs.set_status_flags(1, O_APPEND_FLAG).unwrap();
    assert_eq!(fs.status_flags(1).unwrap() & O_APPEND_FLAG, O_APPEND_FLAG);
}

#[test]
fn forks_share_blocks_until_written() {
    let mut parent = Fs::new();
    parent.put_file(b"/big", &vec![3u8; 64 * BLOCK]).unwrap();
    let mut child = parent.clone();
    assert!(child.shares_with(&parent), "a fork copies no table");
    let fd = child.open(None, b"/big", RW, 2).unwrap();
    child.write(fd, b"x", Some(5)).unwrap();
    // The child copied the tables, the file's inode and one block only.
    assert!(!child.shares_with(&parent));
    let (Some(Some(p)), Some(Some(c))) = (parent.inodes.get(1), child.inodes.get(1)) else {
        panic!()
    };
    let (Node::File(pf), Node::File(cf)) = (&p.node, &c.node) else {
        panic!()
    };
    assert!(!Arc::ptr_eq(
        &pf.blocks[0].clone().unwrap(),
        &cf.blocks[0].clone().unwrap()
    ));
    assert!(Arc::ptr_eq(
        &pf.blocks[1].clone().unwrap(),
        &cf.blocks[1].clone().unwrap()
    ));
    assert_eq!(read_all(&mut parent, b"/big").unwrap()[5], 3);
    assert_eq!(read_all(&mut child, b"/big").unwrap()[5], b'x');
}

#[test]
fn decode_round_trips_and_refuses_corruption() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/d").unwrap();
    fs.put_file(b"/d/f", b"contents").unwrap();
    fs.chdir(b"/d").unwrap();
    let fd = fs.open(None, b"f", RW, 2).unwrap();
    fs.seek(fd, 3, Whence::Set).unwrap();
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    let mut back = Fs::decode(&bytes).unwrap();
    let mut again = Vec::new();
    back.encode(&mut again);
    assert_eq!(bytes, again);
    let mut buf = [0u8; 5];
    assert_eq!(back.read(fd, &mut buf, None), Ok(5));
    assert_eq!(&buf, b"tents");
    assert_eq!(back.getcwd().unwrap(), b"/d");
    for len in 0..bytes.len() {
        assert!(Fs::decode(&bytes[..len]).is_err(), "truncated at {len}");
    }
    let mut extra = bytes.clone();
    extra.push(0);
    assert_eq!(Fs::decode(&extra).err(), Some(DecodeError::Truncated));
    // Flipping any single byte never yields a state that breaks invariants:
    // either it is refused, or every operation below still works.
    for i in 0..bytes.len() {
        let mut bad = bytes.clone();
        bad[i] ^= 0x41;
        if let Ok(mut fs) = Fs::decode(&bad) {
            exercise(&mut fs);
        }
    }
}

/// Runs operations that would panic on an inconsistent state.
pub(crate) fn exercise(fs: &mut Fs) {
    let _ = fs.getcwd();
    for fd in 0..8 {
        let _ = fs.fstat(fd);
        let _ = fs.read(fd, &mut [0u8; 64], None);
        let _ = fs.read_dir(fd, |_| true);
        let _ = fs.poll(fd, &|_| 0);
        let _ = fs.read_pipe(fd, 8, &mut |_| true);
        let _ = fs.write_pipe(fd, b"x");
        let _ = fs.read_event(fd);
        let _ = fs.write_event(fd, 1);
        let _ = fs.epoll_interests(fd);
        let _ = fs.epoll_ctl(fd, EpollOp::Add, 0, 1, 0);
    }
    for fd in 0..8 {
        let _ = fs.close(fd);
    }
    let _ = fs.socket_name(None, b"/d/s");
    let _ = fs.pipe(false, false);
    let _ = fs.stat(None, b"/d/f");
    let _ = fs.unlink(None, b"/d/f", false);
    let _ = fs.unlink(None, b"/d", true);
    let _ = fs.put_file(b"/n/m", b"z");
}

#[derive(Debug, Clone)]
enum Op {
    Write {
        cell: usize,
        file: u8,
        at: u16,
        len: u16,
        byte: u8,
    },
    Truncate {
        cell: usize,
        file: u8,
        size: u16,
    },
    Unlink {
        cell: usize,
        file: u8,
    },
    Rename {
        cell: usize,
        from: u8,
        to: u8,
    },
    Fork {
        cell: usize,
    },
    Snapshot {
        cell: usize,
    },
}

fn op() -> impl Strategy<Value = Op> {
    let cell = 0usize..4;
    prop_oneof![
        4 => (cell.clone(), 0u8..4, 0u16..20_000, 0u16..6000, any::<u8>())
            .prop_map(|(cell, file, at, len, byte)| Op::Write { cell, file, at, len, byte }),
        1 => (cell.clone(), 0u8..4, 0u16..20_000).prop_map(|(cell, file, size)| Op::Truncate { cell, file, size }),
        1 => (cell.clone(), 0u8..4).prop_map(|(cell, file)| Op::Unlink { cell, file }),
        1 => (cell.clone(), 0u8..4, 0u8..4).prop_map(|(cell, from, to)| Op::Rename { cell, from, to }),
        1 => cell.clone().prop_map(|cell| Op::Fork { cell }),
        1 => cell.prop_map(|cell| Op::Snapshot { cell }),
    ]
}

fn path(file: u8) -> Vec<u8> {
    format!("/dir/f{file}").into_bytes()
}

proptest! {
    /// Several cells forked from each other, each against a model of its own
    /// files: a change in one cell is never seen by another.
    #[test]
    fn forked_cells_match_their_models(ops in prop::collection::vec(op(), 1..60)) {
        let mut root = Fs::new();
        root.mkdir(None, b"/dir").unwrap();
        let mut cells = vec![(root, Map::<u8, Vec<u8>>::new())];
        for op in ops {
            let n = cells.len();
            match op {
                Op::Write { cell, file, at, len, byte } => {
                    let (fs, model) = &mut cells[cell % n];
                    let fd = fs.open(None, &path(file), RW, 2).unwrap();
                    let data = vec![byte; len as usize];
                    prop_assert_eq!(fs.write(fd, &data, Some(at as u64)), Ok(len as usize));
                    fs.close(fd).unwrap();
                    let m = model.entry(file).or_default();
                    if len > 0 {
                        let end = at as usize + len as usize;
                        if m.len() < end {
                            m.resize(end, 0);
                        }
                        m[at as usize..end].fill(byte);
                    }
                }
                Op::Truncate { cell, file, size } => {
                    let (fs, model) = &mut cells[cell % n];
                    if let Some(m) = model.get_mut(&file) {
                        let fd = fs.open(None, &path(file), RW, 2).unwrap();
                        fs.truncate(fd, size as u64).unwrap();
                        fs.close(fd).unwrap();
                        m.resize(size as usize, 0);
                    }
                }
                Op::Unlink { cell, file } => {
                    let (fs, model) = &mut cells[cell % n];
                    let expected = if model.remove(&file).is_some() { Ok(()) } else { Err(Error::NotFound) };
                    prop_assert_eq!(fs.unlink(None, &path(file), false), expected);
                }
                Op::Rename { cell, from, to } => {
                    let (fs, model) = &mut cells[cell % n];
                    let result = fs.rename(None, &path(from), None, &path(to));
                    match model.remove(&from) {
                        Some(data) => {
                            prop_assert_eq!(result, Ok(()));
                            model.insert(to, data);
                        }
                        None => prop_assert_eq!(result, Err(Error::NotFound)),
                    }
                }
                Op::Fork { cell } => {
                    let copy = cells[cell % n].clone();
                    cells.push(copy);
                }
                Op::Snapshot { cell } => {
                    let (fs, _) = &mut cells[cell % n];
                    let mut bytes = Vec::new();
                    fs.encode(&mut bytes);
                    *fs = Fs::decode(&bytes).unwrap();
                }
            }
            for (fs, model) in &mut cells {
                let mut bytes = Vec::new();
                fs.encode(&mut bytes);
                prop_assert_eq!(fs.encoded_len(), bytes.len(), "the length encode writes");
                prop_assert_eq!(Fs::decode(&bytes).unwrap().data_bytes(), fs.data_bytes());
                for file in 0..4 {
                    let got = read_all(fs, &path(file)).ok();
                    prop_assert_eq!(got.as_ref(), model.get(&file));
                }
                let listed: Vec<Vec<u8>> = names(fs, b"/dir").into_iter().skip(2).collect();
                let expected: Vec<Vec<u8>> = model.keys().map(|&f| path(f)[5..].to_vec()).collect();
                prop_assert_eq!(listed, expected);
            }
        }
    }
}

/// What a block counts for: its bytes, and its slot in the block list.
const BLOCK_COST: u64 = BLOCK as u64 + SLOT_COST;

/// Design D4 of `add-cell-hierarchy`: what the tables hold for the cell,
/// its file blocks and names, is what the kernel counts against its memory.
#[test]
fn metered_blocks_and_names() {
    let mut fs = Fs::new();
    assert_eq!(fs.charged(), 0);
    fs.mkdir(None, b"/d").unwrap();
    let name = NAME_COST + 1;
    assert_eq!(fs.charged(), name);
    let fd = fs.open(None, b"/d/file", RW, 2).unwrap();
    assert_eq!(fs.charged(), name + NAME_COST + 4);
    assert_eq!(fs.write(fd, &[1; 5000], None), Ok(5000));
    let both = 2 * NAME_COST + 5;
    assert_eq!(fs.charged(), both + 2 * BLOCK_COST, "two blocks");
    assert_eq!(fs.write(fd, &[2], Some(100_000)), Ok(1));
    let both = both + 22 * SLOT_COST;
    assert_eq!(fs.charged(), both + 3 * BLOCK_COST, "holes take slots");
    let mut copy = fs.clone();
    assert_eq!(copy.charged(), 2 * NAME_COST + 5, "a copy got its blocks");
    copy.count_as_source();
    fs.rename(None, b"/d/file", None, b"/d/longer").unwrap();
    assert_eq!(fs.charged(), both + 2 + 3 * BLOCK_COST);
    assert_eq!(
        copy.charged(),
        both + 3 * BLOCK_COST,
        "a fork keeps its own"
    );
    fs.truncate(fd, 10).unwrap();
    assert_eq!(fs.charged(), 2 * NAME_COST + 7 + BLOCK_COST);
    fs.unlink(None, b"/d/longer", false).unwrap();
    assert_eq!(fs.charged(), name + BLOCK_COST, "open: its block stays");
    fs.close(fd).unwrap();
    assert_eq!(fs.charged(), name);
    fs.unlink(None, b"/d", true).unwrap();
    assert_eq!(fs.charged(), 0, "everything given back");
}

/// Socket descriptions are counted, so the kernel charges each socket the
/// cell holds; a duplicate holds the same socket.
#[test]
fn metered_socket_descriptions() {
    let mut fs = Fs::new();
    let a = fs.socket_fd(7, false, false).unwrap();
    let b = fs.socket_fd(8, false, false).unwrap();
    let dup = fs.dup(a, 0, false, false).unwrap();
    assert_eq!(fs.socket_count(), 2);
    fs.close(a).unwrap();
    assert_eq!(fs.socket_count(), 2, "the duplicate holds it");
    fs.close(dup).unwrap();
    assert_eq!(fs.socket_count(), 1);
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    assert_eq!(Fs::decode(&bytes).unwrap().socket_count(), 1);
    fs.close(b).unwrap();
    assert_eq!(fs.socket_count(), 0);
}

proptest! {
    /// Whatever a cell does to its files, what the tables count for it is
    /// what a count from scratch (a decoded snapshot) finds.
    #[test]
    fn metered_count_matches_a_count_from_scratch(ops in prop::collection::vec(op(), 1..60)) {
        let mut fs = Fs::new();
        fs.mkdir(None, b"/dir").unwrap();
        for op in ops {
            match op {
                Op::Write { file, at, len, byte, .. } => {
                    let fd = fs.open(None, &path(file), RW, 2).unwrap();
                    let _ = fs.write(fd, &vec![byte; len as usize], Some(at as u64));
                    fs.close(fd).unwrap();
                }
                Op::Truncate { file, size, .. } => {
                    if let Ok(fd) = fs.open(None, &path(file), RDONLY, 2) {
                        let _ = fs.truncate(fd, size as u64);
                        fs.close(fd).unwrap();
                    }
                }
                Op::Unlink { file, .. } => {
                    let _ = fs.unlink(None, &path(file), false);
                }
                Op::Rename { from, to, .. } => {
                    let to = format!("/dir/renamed-{to}").into_bytes();
                    let _ = fs.rename(None, &path(from), None, &to);
                }
                Op::Fork { .. } => {
                    let mut copy = fs.clone();
                    copy.count_as_source();
                    fs = copy;
                }
                Op::Snapshot { .. } => {}
            }
            let mut bytes = Vec::new();
            fs.encode(&mut bytes);
            prop_assert_eq!(Fs::decode(&bytes).unwrap().charged(), fs.charged());
            let listed = names(&mut fs, b"/dir").into_iter().skip(2);
            let names: u64 = listed.map(|n| NAME_COST + n.len() as u64).sum();
            // The blocks a write would add before the last each file has.
            let mut holes = 0;
            for name in self::names(&mut fs, b"/dir").into_iter().skip(2) {
                let fd = fs.open(None, &[b"/dir/", &name[..]].concat(), RDONLY, 0).unwrap();
                let cost: Vec<u64> = (0..8).map(|b| fs.write_cost(fd, b * BLOCK as u64).0).collect();
                let end = cost.iter().rposition(|&c| c == 0).unwrap_or(0);
                holes += cost[..end].iter().filter(|&&c| c > 0).count() as u64;
                fs.close(fd).unwrap();
            }
            let blocks = fs.data_bytes() / BLOCK as u64;
            let slots = (blocks + holes) * SLOT_COST;
            let held = fs.data_bytes() + slots;
            prop_assert_eq!(fs.charged(), held + NAME_COST + 3 + names);
            // What counts for the slots covers the lists, but for the few
            // slots a short one may have to spare, which its name covers.
            let files = fs.inodes.iter().flatten().filter_map(|i| match &i.node {
                Node::File(f) => Some(f),
                _ => None,
            });
            let lists = files.clone().map(|f| (f.blocks.capacity() * 8) as u64);
            prop_assert!(lists.sum::<u64>() <= slots + 64 * files.count() as u64);
        }
    }
}

/// Opens the directory `path` for reading.
fn open_dir(fs: &mut Fs, dirfd: Option<Fd>, path: &[u8]) -> Result<Fd> {
    let dir = OpenFlags {
        directory: true,
        ..RDONLY
    };
    fs.open(dirfd, path, dir, 0)
}

/// What a snapshot of `fs` decodes to: refused if anything is reachable by
/// no name and no descriptor.
fn encoded(fs: &Fs) -> Fs {
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    Fs::decode(&bytes).expect("a cell's files are consistent")
}

/// A directory removed while open takes no name, as on Linux (`ENOENT`):
/// what was made there was never freed, and moving a directory there never
/// ended (the walk up from a removed directory, which is its own parent).
#[test]
fn a_removed_directory_takes_no_names() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/a").unwrap();
    fs.mkdir(None, b"/b").unwrap();
    fs.put_file(b"/f", b"x").unwrap();
    let fd = open_dir(&mut fs, None, b"/a").unwrap();
    fs.unlink(None, b"/a", true).unwrap();
    let before = fs.charged();
    let gone = Some(fd);
    assert_eq!(fs.open(gone, b"new", RW, 2), Err(Error::NotFound));
    assert_eq!(fs.mkdir(gone, b"new"), Err(Error::NotFound));
    assert_eq!(fs.bind_name(gone, b"new", 1), Err(Error::NotFound));
    assert_eq!(fs.rename(None, b"/f", gone, b"f"), Err(Error::NotFound));
    assert_eq!(fs.rename(None, b"/b", gone, b"b"), Err(Error::NotFound));
    assert_eq!(fs.stat(gone, b".").unwrap().kind, Kind::Dir);
    assert_eq!(fs.charged(), before);
    fs.close(fd).unwrap();
    assert_eq!(encoded(&fs).charged(), before, "nothing is left behind");
}

/// A slash after a name asks for a directory: with it, `unlink` and
/// `rename` leave a file alone. The answers are Linux's (6.18), from a C
/// program with these paths.
#[test]
fn a_slash_after_a_files_name_neither_removes_nor_moves_it() {
    let mut fs = Fs::new();
    for file in [&b"/f"[..], b"/g", b"/full/x"] {
        fs.put_file(file, file).unwrap();
    }
    fs.mkdir(None, b"/d").unwrap();
    let not_dir = Err(Error::NotDir);
    assert_eq!(fs.unlink(None, b"/f/", false), not_dir);
    assert_eq!(fs.unlink(None, b"/f/", true), not_dir);
    assert_eq!(fs.unlink(None, b"/d/", false), Err(Error::IsDir));
    assert_eq!(fs.unlink(None, b"/no/", false), Err(Error::NotFound));
    assert_eq!(fs.open(None, b"/f/x/", RW, 2), Err(Error::NotDir));
    for (from, to, answer) in [
        ("/f/", "/h", not_dir),
        ("/f", "/h/", not_dir),
        ("/f", "/g/", not_dir),
        ("/f/", "/f", not_dir),
        ("/f", "/f/", not_dir),
        ("/f", "/d/", not_dir),
        ("/f/", "/d", not_dir),
        ("/f", "/d", Err(Error::IsDir)),
        ("/d", "/f/", not_dir),
        ("/f/", "/no/x", Err(Error::NotFound)),
        ("/no/", "/h", Err(Error::NotFound)),
        ("/d", "/full/", Err(Error::NotEmpty)),
        ("/d/", "/e/", Ok(())),
        ("/e/", "/d", Ok(())),
    ] {
        let got = fs.rename(None, from.as_bytes(), None, to.as_bytes());
        assert_eq!(got, answer, "{from} to {to}");
    }
    assert_eq!(read_all(&mut fs, b"/f").unwrap(), b"/f");
    assert_eq!(read_all(&mut fs, b"/g").unwrap(), b"/g");
}

/// A rename does not replace the working directory, as `rmdir` does not
/// remove it (`EBUSY`): the cell stayed in a directory that was gone.
#[test]
fn rename_does_not_replace_the_working_directory() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/a").unwrap();
    fs.mkdir(None, b"/b").unwrap();
    fs.chdir(b"/b").unwrap();
    assert_eq!(fs.rename(None, b"/a", None, b"/b"), Err(Error::Busy));
    assert_eq!(fs.getcwd().unwrap(), b"/b");
    assert_eq!(fs.stat(None, b"/a").unwrap().kind, Kind::Dir);
}

/// What a cell does to its directories, each path relative to the working
/// directory or to a directory it holds open, removed or not.
#[derive(Debug, Clone)]
enum DirOp {
    Make(Option<usize>, &'static str),
    Create(Option<usize>, &'static str),
    Remove(Option<usize>, &'static str, bool),
    Rename(Option<usize>, &'static str, Option<usize>, &'static str),
    Chdir(&'static str),
    Open(Option<usize>, &'static str),
    Close(usize),
}

fn dir_op() -> impl Strategy<Value = DirOp> {
    let at = || prop::option::of(0usize..4);
    let path = || prop::sample::select(vec!["a", "b", "/a", "/b", "a/b", "/b/a", "..", ".", "/"]);
    prop_oneof![
        3 => (at(), path()).prop_map(|(at, p)| DirOp::Make(at, p)),
        1 => (at(), path()).prop_map(|(at, p)| DirOp::Create(at, p)),
        3 => (at(), path(), any::<bool>()).prop_map(|(at, p, dir)| DirOp::Remove(at, p, dir)),
        3 => (at(), path(), at(), path()).prop_map(|(a, p, b, q)| DirOp::Rename(a, p, b, q)),
        1 => path().prop_map(DirOp::Chdir),
        2 => (at(), path()).prop_map(|(at, p)| DirOp::Open(at, p)),
        1 => (0usize..4).prop_map(DirOp::Close),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// Whatever a cell does to its directories, those it removed while open
    /// and its working directory included, every call ends, the working
    /// directory has a path, and its files stay ones a snapshot can hold.
    #[test]
    fn directories_stay_a_tree(ops in prop::collection::vec(dir_op(), 1..30)) {
        let mut fs = Fs::new();
        let mut open: Vec<Fd> = Vec::new();
        for op in ops {
            let fd = |at: Option<usize>| at.and_then(|i| open.get(i).copied());
            let _ = match op {
                DirOp::Make(at, p) => fs.mkdir(fd(at), p.as_bytes()),
                DirOp::Create(at, p) => fs
                    .open(fd(at), p.as_bytes(), RW, 2)
                    .and_then(|new| fs.close(new)),
                DirOp::Remove(at, p, dir) => fs.unlink(fd(at), p.as_bytes(), dir),
                DirOp::Rename(a, p, b, q) => fs.rename(fd(a), p.as_bytes(), fd(b), q.as_bytes()),
                DirOp::Chdir(p) => fs.chdir(p.as_bytes()),
                DirOp::Open(at, p) => {
                    let new = open_dir(&mut fs, fd(at), p.as_bytes());
                    new.map(|new| open.push(new))
                }
                DirOp::Close(i) if i < open.len() => fs.close(open.swap_remove(i)),
                DirOp::Close(_) => Ok(()),
            };
            let cwd = fs.getcwd().unwrap();
            prop_assert_eq!(fs.stat(None, &cwd), fs.stat(None, b"."));
            prop_assert_eq!(encoded(&fs).charged(), fs.charged());
        }
    }
}

/// The next `n` names of directory `fd`.
fn next_names(fs: &mut Fs, fd: Fd, n: usize) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    fs.read_dir(fd, |e| {
        let room = out.len() < n;
        if room {
            out.push(e.name.clone());
        }
        room
    })
    .unwrap();
    out
}

/// A directory read in parts gives every name that stays once, whatever is
/// made or removed in between, in the cell and in a copy resumed from a
/// snapshot: removing what was read made the next part skip as many.
#[test]
fn directories_change_while_read() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/d").unwrap();
    let all: Vec<Vec<u8>> = (10..30).map(|i| format!("{i}").into_bytes()).collect();
    let path = |name: &[u8]| [b"/d/", name].concat();
    for name in &all {
        fs.put_file(&path(name), b"").unwrap();
    }
    let fd = open_dir(&mut fs, None, b"/d").unwrap();
    let mut read = Vec::new();
    loop {
        let names = next_names(&mut fs, fd, 7);
        if names.is_empty() {
            break;
        }
        for name in names.iter().filter(|n| n[0] != b'.') {
            fs.unlink(None, &path(name), false).unwrap();
        }
        fs.put_file(b"/d/0", b"").unwrap(); // before what was read
        read.extend(names);
        fs.seek(fd, 0, Whence::Current).unwrap(); // asks, and moves nothing
        fs = encoded(&fs);
    }
    assert_eq!(read[..2], [b".".to_vec(), b"..".to_vec()]);
    assert_eq!(read[2..], all);
}

/// A cell in the middle of a directory of the longest names on every
/// descriptor pays for each place, until it is moved or closed.
#[test]
fn places_in_directories_are_charged() {
    let mut fs = Fs::new();
    let name = |i: usize| format!("/d/{i:0255}").into_bytes();
    for i in 0..4 {
        fs.put_file(&name(i), b"").unwrap();
    }
    let charged = fs.charged();
    let mut fds = Vec::new();
    while let Ok(fd) = open_dir(&mut fs, None, b"/d") {
        assert_eq!(next_names(&mut fs, fd, 4)[3], name(1)[3..]);
        fds.push(fd);
    }
    let n = FD_MAX - 3;
    assert_eq!(fds.len(), n);
    assert_eq!(fs.charged(), charged + n as u64 * PLACE_MAX);
    fs.unlink(None, &name(0), false).unwrap();
    for &fd in &fds {
        assert_eq!(next_names(&mut fs, fd, 4)[0], &name(2)[3..]);
    }
    fs.put_file(&name(0), b"").unwrap_err(); // no descriptor for it
    fs.close(fds.pop().unwrap()).unwrap();
    fs.put_file(&name(0), b"").unwrap();
    assert_eq!(fs.charged(), charged + (n - 1) as u64 * PLACE_MAX);
    for (i, fd) in fds.into_iter().enumerate() {
        match i % 2 {
            0 => fs.close(fd).unwrap(),
            _ => _ = fs.seek(fd, 0, Whence::Set).unwrap(),
        }
    }
    assert_eq!(fs.charged(), charged, "everything given back");
}

/// `lseek` to an offset a directory was read up to goes on from there.
#[test]
fn directory_offsets_are_places_to_go_back_to() {
    let mut fs = Fs::new();
    for name in [b"/d/a", b"/d/b", b"/d/c", b"/d/e"] {
        fs.put_file(name, b"").unwrap();
    }
    let fd = open_dir(&mut fs, None, b"/d").unwrap();
    next_names(&mut fs, fd, 3); // `.`, `..`, `a`
    assert_eq!(next_names(&mut fs, fd, 1), [b"b"]);
    let after = fs.seek(fd, 0, Whence::Current).unwrap();
    let rest = next_names(&mut fs, fd, 9);
    assert_eq!(rest, [b"c", b"e"]);
    fs.seek(fd, after as i64, Whence::Set).unwrap();
    assert_eq!(next_names(&mut fs, fd, 9), rest);
    fs.seek(fd, 0, Whence::Set).unwrap();
    assert_eq!(next_names(&mut fs, fd, 9).len(), 6);
}

/// `open` with no descriptor left makes and empties nothing, as on Linux.
#[test]
fn open_without_a_free_descriptor_changes_nothing() {
    let mut fs = Fs::new();
    fs.put_file(b"/f", b"kept").unwrap();
    while fs.open(None, b"/f", RDONLY, 0).is_ok() {}
    let cut = OpenFlags {
        truncate: true,
        ..RW
    };
    assert_eq!(fs.open(None, b"/f", cut, 2), Err(Error::TooManyFiles));
    assert_eq!(fs.open(None, b"/new", RW, 2), Err(Error::TooManyFiles));
    fs.close(3).unwrap();
    assert_eq!(read_all(&mut fs, b"/f").unwrap(), b"kept");
    assert_eq!(fs.stat(None, b"/new"), Err(Error::NotFound));
}

/// A hole takes no block but a slot of the file's block list, which counts
/// too: a byte at the far end of a file took 512 KiB counted as 4 KiB.
#[test]
fn metered_holes() {
    let mut fs = Fs::new();
    let fd = fs.open(None, b"/f", RW, 2).unwrap();
    let (named, block) = (fs.charged(), BLOCK as u64);
    let last = DATA_MAX / block - 1;
    assert_eq!(
        fs.write_cost(fd, DATA_MAX - 1).0,
        block + (last + 1) * SLOT_COST
    );
    assert_eq!(fs.write(fd, b"x", Some(DATA_MAX - 1)), Ok(1));
    assert_eq!(fs.charged(), named + block + (last + 1) * SLOT_COST);
    assert!(last * SLOT_COST >= 512 << 10, "what the list takes");
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    assert_eq!(Fs::decode(&bytes).unwrap().charged(), fs.charged());
    assert_eq!(fs.write_cost(fd, 0).0, block, "a hole filled");
    assert_eq!(fs.write(fd, b"x", Some(0)), Ok(1));
    assert_eq!(fs.charged(), named + 2 * block + (last + 1) * SLOT_COST);
    assert_eq!(fs.write_cost(fd, 1).0, 0, "a block it has");
    // A write refused half way leaves nothing counted.
    fs.truncate(fd, 1).unwrap();
    assert_eq!(fs.charged(), named + BLOCK_COST);
    assert_eq!(fs.write_with(fd, DATA_MAX - 1, 1, |_| false), Ok(None));
    assert_eq!(fs.charged(), named + BLOCK_COST);
    fs.close(fd).unwrap();
    fs.unlink(None, b"/f", false).unwrap();
    assert_eq!(fs.charged(), 0, "everything given back");
}

/// A file full of holes takes one byte a hole in an encoding and
/// [`SLOT_COST`] in memory: the room to decode it counts that, also when
/// the bytes end early (`tests/decode_room.rs` measures it).
#[test]
fn decode_room_counts_holes() {
    let mut fs = Fs::new();
    let fd = fs.open(None, b"/holes", RW, 3).unwrap();
    fs.write(fd, b"x", Some(DATA_MAX - 1)).unwrap();
    let slots = DATA_MAX / BLOCK as u64;
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    assert!((bytes.len() as u64) < slots + 2 * BLOCK as u64, "small");
    let lists = slots * SLOT_COST;
    let room = Fs::decode_room(&bytes);
    assert!((lists..lists + (1 << 20)).contains(&room), "{room}");
    assert!(room >= Fs::decode(&bytes).unwrap().charged());
    let cut = &bytes[..bytes.len() - BLOCK / 2]; // in the last block
    assert!(Fs::decode(cut).is_err());
    assert!(Fs::decode_room(cut) >= lists, "allocated by then");
    for short in 0..8 {
        assert_eq!(Fs::decode_room(&bytes[..short]), short as u64);
    }
}
