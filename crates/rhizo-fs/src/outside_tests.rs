//! Host tests of a cell's files as the host reads them (task 6.1 of
//! `add-web-chat`).

use super::view_tests::lock;
use super::*;
use proptest::prelude::*;
use std::collections::BTreeSet;
use std::format;
use std::vec::Vec;

/// All of directory `path`, asked for `most` names at a time, with `between`
/// done after each part.
fn listed(
    fs: &mut Fs,
    path: &[u8],
    most: usize,
    mut between: impl FnMut(&mut Fs),
) -> Result<Vec<(Vec<u8>, Found)>> {
    let mut all: Vec<(Vec<u8>, Found)> = Vec::new();
    loop {
        let (mut taken, mut more) = (Vec::new(), false);
        let after = all.last().map_or(Vec::new(), |e| e.0.clone());
        fs.own_names(path, &after, |name, kind| {
            more = taken.len() == most;
            if !more {
                taken.push((name.to_vec(), kind));
            }
            !more
        })?;
        all.extend(taken);
        if !more {
            return Ok(all);
        }
        between(fs);
    }
}

fn read(fs: &Fs, path: &[u8], at: u64, most: usize) -> Result<(u64, Vec<u8>)> {
    let mut out = Vec::new();
    out.try_reserve_exact(most).unwrap();
    fs.own_read(path, at, &mut out).map(|size| (size, out))
}

/// Files with holes and without, read in parts of any size, are what was
/// written; past the end there is nothing.
#[test]
fn a_file_is_read_in_parts() {
    let mut fs = Fs::new();
    let data: Vec<u8> = (0..100 << 10).map(|i| (i % 251) as u8).collect();
    fs.write_file(b"/a", &data).unwrap();
    for part in [1000, BLOCK, 64 << 10] {
        let mut got = Vec::new();
        while got.len() < data.len() {
            let (size, bytes) = read(&fs, b"//a", got.len() as u64, part).unwrap();
            assert_eq!(size, data.len() as u64);
            assert!(!bytes.is_empty());
            got.extend(bytes);
        }
        assert_eq!(got, data);
    }
    for at in [data.len() as u64, u64::MAX] {
        assert_eq!(
            read(&fs, b"/a", at, 10),
            Ok((data.len() as u64, Vec::new()))
        );
    }
    fs.write_file(b"/a", b"short").unwrap();
    assert_eq!(read(&fs, b"/a", 4, 10), Ok((5, b"t".to_vec())));
    assert_eq!(read(&fs, b"/a", 1000, 10), Ok((5, Vec::new())));
}

/// Nothing is followed, opened or entered, and what is no plain path of the
/// cell's own files says why.
#[test]
fn only_the_cells_own_files_are_reached() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/d").unwrap();
    fs.write_file(b"/d/f", b"mine").unwrap();
    fs.symlink(b"/d", None, b"/to_dir").unwrap();
    fs.symlink(b"/d/f", None, b"/to_file").unwrap();
    fs.bind_name(None, b"/sock", 7).unwrap();

    let mut other = Fs::new();
    other.mkdir(None, b"/s").unwrap();
    other.write_file(b"/s/secret", b"theirs").unwrap();
    let snapshot = other.snapshot(b"/s").unwrap();
    fs.mount_snapshot(b"/copy", &snapshot).unwrap();
    let volume = other.share(b"/s", lock).unwrap();
    fs.mount_live(b"/live", &volume, true).unwrap();

    let all = listed(&mut fs, b"/", 100, |_| {}).unwrap();
    let kind = |name: &[u8]| all.iter().find(|e| e.0 == name).map(|e| e.1);
    assert_eq!(kind(b"d"), Some(Found::Dir));
    assert_eq!(kind(b"to_dir"), Some(Found::Link));
    assert_eq!(kind(b"sock"), Some(Found::Other));
    assert_eq!(kind(b"copy"), Some(Found::Mount));
    assert_eq!(kind(b"live"), Some(Found::Mount));

    for (path, why) in [
        (&b"/to_file"[..], Error::Loop),
        (b"/to_dir/f", Error::Loop),
        (b"/copy/secret", Error::CrossDevice),
        (b"/live/secret", Error::CrossDevice),
        (b"/live", Error::CrossDevice),
        (b"/dev/null", Error::NotFound),
        (b"/sock", Error::NoDevice),
        (b"/d", Error::IsDir),
        (b"/d/f/g", Error::NotDir),
        (b"/d/../d/f", Error::Invalid),
        (b"/d/./f", Error::Invalid),
        (b"d/f", Error::Invalid),
        (b"", Error::Invalid),
        (b"/none", Error::NotFound),
        (&[b'/'; PATH_MAX], Error::NameTooLong),
    ] {
        assert_eq!(read(&fs, path, 0, 10), Err(why), "{path:?}");
    }
    for path in [&b"/copy"[..], b"/live"] {
        let none = fs.own_names(path, b"", |_, _| panic!("a name of another's"));
        assert_eq!(none, Err(Error::CrossDevice));
    }
    let of_file = fs.own_names(b"/d/f", b"", |_, _| true);
    assert_eq!(of_file, Err(Error::NotDir));
    // The owner's too: they are the volume's while it is shared.
    assert_eq!(read(&other, b"/s/secret", 0, 10), Err(Error::CrossDevice));
    assert_eq!(read(&fs, b"/d/f", 0, 10), Ok((4, b"mine".to_vec())));
}

proptest! {
    /// Over one listing no name comes twice, and one there from the first
    /// part to the last is there.
    #[test]
    fn a_name_that_stays_is_listed_once(
        most in 1usize..6,
        made in proptest::collection::btree_set(0u32..60, 0..40),
        changes in proptest::collection::vec((0u32..60, any::<bool>()), 0..40),
    ) {
        let mut fs = Fs::new();
        let path = |n: u32| format!("/d/{n}").into_bytes();
        fs.mkdir(None, b"/d").unwrap();
        for &n in &made {
            fs.write_file(&path(n), b"").unwrap();
        }
        let (mut stayed, mut left) = (made, changes.into_iter());
        let all = listed(&mut fs, b"/d", most, |fs| {
            for (n, make) in left.by_ref().take(3) {
                if make {
                    fs.write_file(&path(n), b"").unwrap();
                } else if fs.unlink(None, &path(n), false).is_ok() {
                    stayed.remove(&n);
                }
            }
        }).unwrap();
        let names: BTreeSet<_> = all.iter().map(|e| e.0.clone()).collect();
        prop_assert_eq!(names.len(), all.len());
        for n in stayed {
            prop_assert!(names.contains(format!("{n}").as_bytes()), "{} left out", n);
        }
    }
}
