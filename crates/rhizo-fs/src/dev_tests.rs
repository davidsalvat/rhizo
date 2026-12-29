//! Host tests of `/dev` (change `add-device-files`).

use super::tests::{RDONLY, RW, names, read_all};
use super::*;
use alloc::vec;

const DIR: OpenFlags = OpenFlags {
    directory: true,
    ..RDONLY
};

/// Spec `files`, "Device files": every cell has them, by any path, and
/// nothing of the cell's holds them.
#[test]
fn every_cell_has_its_device_files() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/a").unwrap();
    fs.mkdir(None, b"/z").unwrap();
    assert_eq!(names(&mut fs, b"/"), [&b"."[..], b"..", b"a", b"dev", b"z"]);
    let files = [&b"full"[..], b"null", b"random", b"urandom", b"zero"];
    assert_eq!(names(&mut fs, b"/dev")[2..], files);
    let zero = Kind::Device(Device::Zero);
    for path in [&b"/dev/zero"[..], b"dev/zero", b"/a/../dev/./zero"] {
        assert_eq!(fs.stat(None, path).unwrap().kind, zero);
        let fd = fs.open(None, path, RW, 2).unwrap();
        assert_eq!(fs.kind(fd), Ok(zero));
        fs.close(fd).unwrap();
    }
    fs.chdir(b"/dev").unwrap();
    assert_eq!(fs.getcwd().unwrap(), b"/dev");
    assert_eq!(fs.stat(None, b"zero").unwrap().kind, zero);
    assert_eq!(fs.stat(None, b"../a").unwrap().kind, Kind::Dir);
    assert_eq!(
        fs.stat(None, b"/dev/none").map(|_| ()),
        Err(Error::NotFound)
    );
    assert_eq!(
        fs.stat(None, b"/dev/null/x").map(|_| ()),
        Err(Error::NotDir)
    );
}

/// Read a name at a time, the kernel's names come once and in their place.
#[test]
fn names_are_read_in_parts() {
    let mut fs = Fs::new();
    for d in [&b"/a"[..], b"/dez", b"/z"] {
        fs.mkdir(None, d).unwrap();
    }
    for (path, all) in [
        (&b"/"[..], vec!["a", "dev", "dez", "z"]),
        (b"/dev", vec!["full", "null", "random", "urandom", "zero"]),
    ] {
        let mut fs = fs.clone();
        let fd = fs.open(None, path, DIR, 0).unwrap();
        let mut got = Vec::new();
        while fs
            .read_dir(fd, |e| {
                let more = got.last() != Some(&vec![]);
                if more {
                    got.push(e.name.clone());
                    got.push(vec![]);
                }
                more
            })
            .unwrap()
            != 0
        {
            got.pop();
            // Suspended and resumed in the middle, it goes on.
            let mut bytes = Vec::new();
            fs.encode(&mut bytes);
            fs = Fs::decode(&bytes).unwrap();
        }
        let got: Vec<_> = got[2..]
            .iter()
            .map(|n| str::from_utf8(n).unwrap())
            .collect();
        assert_eq!(got, all);
    }
}

/// Spec `files`, "A cell cannot change /dev".
#[test]
fn a_cell_cannot_change_dev() {
    let mut fs = Fs::new();
    fs.put_file(b"/f", b"x").unwrap();
    fs.mkdir(None, b"/d").unwrap();
    let create = OpenFlags { create: true, ..RW };
    let only = OpenFlags {
        exclusive: true,
        ..create
    };
    let readonly = Err(Error::ReadOnly);
    for (did, expected) in [
        (fs.unlink(None, b"/dev/null", false), readonly),
        (fs.unlink(None, b"/dev", true), Err(Error::Busy)),
        (fs.unlink(None, b"/dev", false), Err(Error::IsDir)),
        (fs.mkdir(None, b"/dev"), Err(Error::Exists)),
        (fs.mkdir(None, b"/dev/x"), readonly),
        (fs.rename(None, b"/f", None, b"/dev/null"), readonly),
        (fs.rename(None, b"/f", None, b"/dev/x"), readonly),
        (fs.rename(None, b"/dev/null", None, b"/n"), readonly),
        (fs.rename(None, b"/dev", None, b"/n"), Err(Error::Busy)),
        (fs.rename(None, b"/d", None, b"/dev"), Err(Error::Busy)),
        (
            fs.rename_new(None, b"/d", None, b"/dev"),
            Err(Error::Exists),
        ),
        (fs.bind_name(None, b"/dev/s", 3), readonly),
        (fs.bind_name(None, b"/dev", 3), Err(Error::Exists)),
        (fs.open(None, b"/dev/x", create, 2).map(drop), readonly),
        (
            fs.open(None, b"/dev/null", only, 2).map(drop),
            Err(Error::Exists),
        ),
        (fs.put_file(b"/dev/x", b"y"), readonly),
        (fs.write_file(b"/dev/x", b"y"), readonly),
        (fs.write_file(b"/dev/null", b"y"), readonly),
        (fs.write_file(b"/dev/null/x", b"y"), readonly),
        (fs.snapshot(b"/dev").map(drop), Err(Error::Busy)),
    ] {
        assert_eq!(did, expected);
    }
    let view = fs.snapshot(b"/d").unwrap();
    assert_eq!(fs.mount_snapshot(b"/dev", &view), readonly);
    assert_eq!(fs.mount_snapshot(b"/dev/x", &view), readonly);
    assert_eq!(names(&mut fs, b"/dev").len(), 7);
}

/// Descriptors and the working directory in `/dev` go through a snapshot;
/// a number past its files is refused.
#[test]
fn a_snapshot_keeps_what_is_open() {
    let mut fs = Fs::new();
    let mut plain = Vec::new();
    fs.encode(&mut plain);
    let null = fs.open(None, b"/dev/null", RW, 2).unwrap();
    fs.open(None, b"/dev", DIR, 0).unwrap();
    fs.chdir(b"/dev").unwrap();
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    let back = Fs::decode(&bytes).unwrap();
    assert_eq!(back.kind(null), Ok(Kind::Device(Device::Null)));
    assert_eq!(back.getcwd().unwrap(), b"/dev");
    let mut past = bytes.clone();
    past[..4].copy_from_slice(&(dev::DEV + 1).to_le_bytes());
    assert!(Fs::decode(&past).is_err(), "a file as working directory");
    let at = bytes
        .windows(4)
        .rposition(|w| w == (dev::DEV + 2).to_le_bytes())
        .unwrap();
    let mut past = bytes;
    past[at..at + 4].copy_from_slice(&(dev::DEV + 6).to_le_bytes());
    assert!(Fs::decode(&past).is_err(), "no such file");
}

/// A cell saved with a `/dev` of its own keeps it.
#[test]
fn an_older_cell_keeps_its_own_dev() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/dew").unwrap();
    fs.put_file(b"/dew/null", b"kept").unwrap();
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    let at = bytes.windows(3).position(|w| w == b"dew").unwrap();
    bytes[at + 2] = b'v';
    let mut old = Fs::decode(&bytes).unwrap();
    assert_eq!(read_all(&mut old, b"/dev/null").unwrap(), b"kept");
    assert_eq!(names(&mut old, b"/"), [&b"."[..], b"..", b"dev"]);
}

/// `fchdir`, to a directory removed since it was opened too.
#[test]
fn fchdir_goes_where_the_descriptor_is() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/d").unwrap();
    fs.put_file(b"/f", b"").unwrap();
    let d = fs.open(None, b"/d", DIR, 0).unwrap();
    let f = fs.open(None, b"/f", RDONLY, 0).unwrap();
    fs.fchdir(d).unwrap();
    assert_eq!(fs.getcwd().unwrap(), b"/d");
    assert_eq!(fs.fchdir(f), Err(Error::NotDir));
    assert_eq!(fs.fchdir(99), Err(Error::BadFd));
    fs.chdir(b"/").unwrap();
    fs.unlink(None, b"/d", true).unwrap();
    assert_eq!(fs.fchdir(d), Err(Error::NotFound));
}

/// Errors as on Linux where a device is no regular file.
#[test]
fn a_device_is_no_regular_file() {
    let mut fs = Fs::new();
    let null = fs.open(None, b"/dev/null", RW, 2).unwrap();
    assert_eq!(fs.truncate(null, 0), Err(Error::Invalid));
    let ep = fs.epoll_create(false).unwrap();
    assert_eq!(fs.epoll_ctl(ep, EpollOp::Add, null, 1, 0), Err(Error::Perm));
}

/// The devices take no memory of a cell, so nothing done to them asks for
/// any: one with none left opens them emptied, as `> /dev/null` does.
#[test]
fn a_cell_without_room_uses_its_devices() {
    let mut fs = Fs::new();
    fs.own();
    let cut = OpenFlags {
        create: true,
        truncate: true,
        ..RW
    };
    for name in ["full", "null", "random", "urandom", "zero"] {
        let path = ["/dev/", name].concat();
        fs.open(None, path.as_bytes(), cut, 2).unwrap();
        let removed = fs.unlink(None, path.as_bytes(), false);
        assert_eq!(removed, Err(Error::ReadOnly));
    }
}
