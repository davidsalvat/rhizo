//! Encoded files no cell could have made: decoding refuses them, however
//! they are forged, since the operations panic or never end on them.

use super::*;

/// A slot of a forged inode table.
enum Slot<'a> {
    /// `links`, `parent` and entries of a directory.
    Dir(u32, u32, &'a [(&'a str, u32)]),
    /// `links` of an empty file.
    File(u32),
}
use Slot::{Dir, File};

fn word(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

/// The encoding of `inodes`, those of `open` open, the working directory
/// `cwd` and nothing else.
fn forged(cwd: u32, inodes: &[Slot], open: &[u32]) -> Vec<u8> {
    let mut b = Vec::new();
    word(&mut b, cwd);
    word(&mut b, inodes.len() as u32);
    for slot in inodes {
        match slot {
            Dir(links, parent, entries) => {
                b.extend_from_slice(&[1, 0]);
                word(&mut b, *links);
                word(&mut b, *parent);
                word(&mut b, entries.len() as u32);
                for (name, ino) in *entries {
                    b.extend_from_slice(&(name.len() as u16).to_le_bytes());
                    b.extend_from_slice(name.as_bytes());
                    word(&mut b, *ino);
                }
            }
            File(links) => {
                b.extend_from_slice(&[1, 1]);
                word(&mut b, *links);
                b.extend_from_slice(&[0; 12]); // size, blocks
            }
        }
    }
    word(&mut b, open.len() as u32);
    for &ino in open {
        b.extend_from_slice(&[1, 1]);
        word(&mut b, ino);
        b.extend_from_slice(&[0; 12]); // offset, flags
        word(&mut b, 1);
    }
    word(&mut b, open.len() as u32);
    for d in 0..open.len() as u32 {
        b.push(1);
        word(&mut b, d);
        b.push(0);
    }
    word(&mut b, 0);
    word(&mut b, u32::MAX);
    b
}

fn decoded(cwd: u32, inodes: &[Slot], open: &[u32]) -> Option<DecodeError> {
    Fs::decode(&forged(cwd, inodes, open)).err()
}

#[test]
fn trees_no_cell_can_make_are_refused() {
    let corrupt = Some(DecodeError::Corrupt);
    let (root, d) = (Dir(1, 0, &[("d", 1)]), Dir(1, 0, &[]));
    assert_eq!(decoded(1, &[root, d], &[]), None, "a plain tree");
    let bare = || Dir(1, 0, &[]);
    assert_eq!(decoded(0, &[bare(), Dir(0, 1, &[])], &[1]), None);
    assert_eq!(decoded(0, &[bare(), File(0)], &[1]), None, "removed, open");

    // The same with no descriptor to hold them: nothing would free them.
    assert_eq!(decoded(0, &[bare(), Dir(0, 1, &[])], &[]), corrupt);
    assert_eq!(decoded(0, &[bare(), File(0)], &[]), corrupt);
    // The root's parent is a directory the cell may remove.
    let bad = [Dir(1, 1, &[("d", 1)]), Dir(1, 0, &[])];
    assert_eq!(decoded(0, &bad, &[]), corrupt);
    // Removed directories, each the other's parent.
    let bad = [bare(), Dir(0, 2, &[]), Dir(0, 1, &[])];
    assert_eq!(decoded(0, &bad, &[1, 2]), corrupt);
    // Named directories, each in the other.
    let bad = [bare(), Dir(1, 2, &[("a", 2)]), Dir(1, 1, &[("b", 1)])];
    assert_eq!(decoded(0, &bad, &[]), corrupt);
    // A removed directory holding a name.
    let bad = [bare(), Dir(0, 1, &[("f", 2)]), File(1)];
    assert_eq!(decoded(0, &bad, &[1]), corrupt);
    // A removed directory as the working directory: gone once closed.
    let bad = [bare(), Dir(0, 1, &[])];
    assert_eq!(decoded(1, &bad, &[1]), corrupt);
    // A file with two names: there are no hard links.
    let bad = [Dir(1, 0, &[("a", 1), ("b", 1)]), File(2)];
    assert_eq!(decoded(0, &bad, &[]), corrupt);
}

/// Checking a tree takes time in proportion to its size, however deep it
/// is: 100,000 directories, each in the one before, took 5 * 10^9 steps.
#[test]
fn deep_trees_are_checked_once() {
    let n = 100_000u32;
    let entries: Vec<_> = (1..=n).map(|i| [("d", i)]).collect();
    let mut inodes: Vec<_> = (0..n)
        .map(|i| Dir(1, i.saturating_sub(1), &entries[i as usize]))
        .collect();
    inodes.push(Dir(1, n - 1, &[]));
    let start = std::time::Instant::now();
    assert_eq!(decoded(0, &inodes, &[]), None);
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

/// Tables with more slots than descriptors could ever fill are refused
/// before memory is taken for them: 40 bytes for each byte of the file.
#[test]
fn more_descriptions_than_descriptors_are_refused() {
    let mut b = forged(0, &[Dir(1, 0, &[])], &[]);
    b.truncate(b.len() - 16); // the four counts after the inodes
    let empty = 4096;
    word(&mut b, empty);
    b.resize(b.len() + empty as usize, 0);
    b.extend_from_slice(&[0; 8]);
    word(&mut b, u32::MAX);
    assert_eq!(Fs::decode(&b).err(), Some(DecodeError::Corrupt));
}

/// The mark of a process's place, which counts for no open file and reads as
/// a program that runs, is in no file.
#[test]
fn a_place_from_a_file_is_refused() {
    let mut fs = Fs::new();
    let fd = fs.open(None, b"/", OpenFlags::default(), 0).unwrap();
    assert!(Fs::decode(&encoded(&fs)).is_ok());
    fs.desc_mut(fd).unwrap().flags |= PLACE;
    let refused = Fs::decode(&encoded(&fs)).err();
    assert_eq!(refused, Some(DecodeError::Corrupt));
}

fn encoded(fs: &Fs) -> Vec<u8> {
    let mut b = Vec::new();
    fs.encode(&mut b);
    b
}

/// The descriptors of cell handles' entries (spec `snapshots`, "Cell
/// handle descriptors in snapshots") come back with their labels.
#[test]
fn handle_descriptors_are_encoded_by_label() {
    let mut fs = Fs::new();
    let long = [b'x'; 64];
    let a = fs.handle_fd(b"peer.1_-Z", true).unwrap();
    let b = fs.handle_fd(&long, false).unwrap();
    let c = fs.dup(a, 0, false, false).unwrap();
    let mut back = Fs::decode(&encoded(&fs)).unwrap();
    assert_eq!(encoded(&back), encoded(&fs));
    for (fd, label) in [(a, &b"peer.1_-Z"[..]), (b, &long), (c, b"peer.1_-Z")] {
        assert_eq!(back.handle_label(fd), Ok(label));
        assert_eq!(back.status_flags(fd), Ok(O_PATH_FLAG));
    }
    assert_eq!(back.cloexec(a, None), Ok(true));
    back.close(a).unwrap();
    assert_eq!(back.handle_label(c), Ok(&b"peer.1_-Z"[..]));
}

/// A forged one: a label no handle has, a descriptor that is not
/// `O_PATH`, or one on an object that is no label.
#[test]
fn forged_handle_descriptors_are_refused() {
    let mut fs = Fs::new();
    fs.handle_fd(b"peer", false).unwrap();
    let good = encoded(&fs);
    let label = good.windows(6).position(|w| w == b"\x03\x04peer").unwrap();
    let target = good
        .windows(17)
        .position(|w| w[0] == 9 && w[13..] == O_PATH_FLAG.to_le_bytes())
        .unwrap();
    let edited = |at: usize, with: &[u8]| {
        let mut b = good.clone();
        b[at..at + with.len()].copy_from_slice(with);
        Fs::decode(&b).err()
    };
    let corrupt = Some(DecodeError::Corrupt);
    assert_eq!(edited(label, b"\x03\x04pear"), None);
    for bad in [&b"p/er"[..], b"p\0er", b"p er", b"\xff\xfe\xfd\xfc"] {
        assert_eq!(edited(label + 2, bad), corrupt, "{bad:?}");
    }
    assert_eq!(edited(label, &[4]), corrupt, "an unknown object");
    assert_eq!(edited(target, &[4]), corrupt, "an event counter's");
    assert_eq!(edited(target + 1, &[7]), corrupt, "no such object");
    assert_eq!(edited(target + 13, &[0; 4]), corrupt, "not `O_PATH`");
    for len in [0u8, 65, 255] {
        let mut b = good[..label + 1].to_vec();
        b.push(len);
        b.extend_from_slice(&vec![b'x'; usize::from(len)]);
        b.extend_from_slice(&good[label + 6..]);
        assert_eq!(Fs::decode(&b).err(), corrupt, "{len} bytes");
    }
}
