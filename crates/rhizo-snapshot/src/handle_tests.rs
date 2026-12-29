//! Format version 12: the handles section and bundles (spec `snapshots`,
//! handles in snapshots and upgrades; design D13 and D20 of
//! `add-cell-hierarchy`). Every test's name holds `handles`.

use super::*;
use crate::bundle::BundleError;
use proptest::prelude::*;
use rhizo_cap::limits::{MESSAGE_MAX, QUEUE_MESSAGES_MAX};
use rhizo_cap::{Label, Rights};
use rhizo_cell::space;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::Aarch64;
use rhizo_net::{Family, Options, Park, Saved, Type};

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);

/// A channel endpoint's socket record, reset and parked as `Net::export`
/// writes it.
pub(super) fn endpoint_record() -> Record {
    Record {
        family: Family::Unix,
        ty: Type::SeqPacket,
        state: Saved::Reset,
        local: None,
        opts: Options::default(),
        parked: Some(Park { boot: 5, key: 6 }),
    }
}

/// Handles of every kind: a cell handle kept by key, an endpoint of a
/// channel kept whole (link 0) with two messages queued, its peer (link
/// 1) with none, and an endpoint whose peer is elsewhere.
pub(super) fn every_kind() -> Handles {
    let label = |l: &[u8]| Label::new(l).unwrap();
    Handles {
        sessions: Vec::new(),
        handles: vec![
            Handle {
                kind: HandleKind::Cell,
                rights: Rights::MESSAGE.union(Rights::OBSERVE),
                label: label(b"tools"),
                socket: None,
                link: None,
                park: Some((0xb007, 0x5eed)),
            },
            Handle {
                kind: HandleKind::Endpoint,
                rights: Rights::SEND.union(Rights::RECEIVE),
                label: label(b"loop"),
                socket: Some(0),
                link: Some(0),
                park: None,
            },
            Handle {
                kind: HandleKind::Endpoint,
                rights: Rights::RECEIVE,
                label: Label::default(),
                socket: Some(1),
                link: Some(1),
                park: None,
            },
            Handle {
                kind: HandleKind::Endpoint,
                rights: Rights::SEND,
                label: label(b"out"),
                socket: Some(2),
                link: None,
                park: None,
            },
        ],
        messages: vec![(0, b"first".to_vec()), (0, Vec::new())],
    }
}

/// The exported bytes of a one-page cell holding three endpoint sockets
/// (descriptors 0 to 2) and `handles`.
pub(super) fn exported(handles: &Handles) -> Vec<u8> {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(64));
    let mut tlb = RecordingTlb::default();
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, 0x60_0000, 0x1000, RW).unwrap();
    let c = Cell::new(3, pt.root(), 0x40_0000, 0x7fff_0000, 0x61_0000);
    let mut fs = Fs::new();
    for h in 0..3 {
        fs.socket_fd(h, false, false).unwrap();
    }
    let records = [endpoint_record(), endpoint_record(), endpoint_record()];
    let snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &fs,
        &records,
        handles,
        0,
        &mut mem,
        &mut frames,
        |_, _, _| unreachable!("nothing shared"),
        false,
        0,
    );
    snap.export(&mem, crc32c)
}

/// `bytes`, an exported snapshot, with its handles section's contents
/// replaced by `section` (its length set to match) and the checksum made
/// right again, as a hostile file has it.
pub(super) fn with_section(bytes: &[u8], section: &[u8]) -> Vec<u8> {
    let snap = Snapshot::from_bytes(bytes.to_vec(), Machine::Aarch64, crc32c).unwrap();
    let (at, tree) = (snap.handles_at(), snap.signals);
    let mut b = bytes[..at].to_vec();
    b.extend_from_slice(&(section.len() as u64).to_le_bytes());
    b.extend_from_slice(section);
    b.extend_from_slice(&bytes[tree..]);
    sealed(b)
}

/// `bytes` with its last four bytes the checksum of the rest.
fn sealed(mut bytes: Vec<u8>) -> Vec<u8> {
    if let Some(end) = bytes.len().checked_sub(CHECKSUM) {
        let sum = crc32c(&bytes[..end]);
        bytes[end..].copy_from_slice(&sum.to_le_bytes());
    }
    bytes
}

/// The contents of the section for `h`, without its length.
pub(super) fn section(h: &Handles) -> Vec<u8> {
    let mut b = Vec::new();
    handles::encode(h, &mut b);
    b.split_off(8)
}

/// Spec `snapshots`, "Handles in snapshots": every kind of record, its
/// rights, label, socket, link and key, and the messages queued, come
/// back through export and decoding, with one encoding; a cell that held
/// none costs the empty section alone. Replacing the section keeps the
/// tree section and every page.
#[test]
fn handles_round_trip() {
    let h = every_kind();
    let bytes = exported(&h);
    assert_eq!(bytes, exported(&h), "deterministic");
    let snap = Snapshot::from_bytes(bytes.clone(), Machine::Aarch64, crc32c).unwrap();
    assert!(snap.has_handles());
    assert_eq!(snap.handles(), h);
    let none = exported(&Handles::default());
    assert_eq!(bytes.len() - none.len(), section(&h).len() - 8);
    let mut snap = Snapshot::from_bytes(none, Machine::Aarch64, crc32c).unwrap();
    assert!(!snap.has_handles() && snap.handles().is_empty());
    let tree = snap.tree();
    assert!(snap.set_handles(&h));
    assert_eq!(snap.handles(), h);
    assert_eq!(snap.tree(), tree);
    let again = snap.export(&FakePhysicalMemory::new(), crc32c);
    assert_eq!(again, bytes, "as if captured with them");
}

/// Spec `snapshots`, loaded snapshots hold no authority: a forged handles
/// section is refused by name, never trusted and never a panic.
#[test]
fn forged_handles_are_refused() {
    let good = exported(&Handles::default());
    let refused = |section: &[u8], why: &str| {
        let b = with_section(&good, section);
        assert_eq!(
            Snapshot::from_bytes(b, Machine::Aarch64, crc32c),
            Err(FormatError::BadHandles),
            "{why}"
        );
    };
    let base = every_kind();
    let edited = |f: &dyn Fn(&mut Handles)| {
        let mut h = base.clone();
        f(&mut h);
        section(&h)
    };
    // Field by field: the record's bytes are kind (0), rights (1..3), label
    // length (3), socket (4..8), link (8..12), boot (12..20), key (20..28).
    let first = 4;
    let mut kind = section(&base);
    kind[first] = 2;
    refused(&kind, "unknown kind");
    let mut rights = section(&base);
    rights[first + 1] = Rights::SEND.bits() as u8;
    refused(&rights, "a right of another kind");
    let mut long = section(&base);
    long[first + 3] = 200;
    refused(&long, "label past the section");
    let mut bad_label = section(&base);
    bad_label[first + 28] = b'/';
    refused(&bad_label, "a label with a slash");
    refused(
        &edited(&|h| h.handles[0].label = Label::default()),
        "a cell handle without a label",
    );
    refused(
        &edited(&|h| h.handles[0].park = None),
        "a cell handle without a key",
    );
    refused(
        &edited(&|h| h.handles[0].socket = Some(2)),
        "a cell handle with a socket",
    );
    refused(
        &edited(&|h| h.handles[0].link = Some(4)),
        "a cell handle with a link",
    );
    refused(
        &edited(&|h| h.handles[3].socket = Some(3)),
        "an endpoint on no socket record",
    );
    refused(
        &edited(&|h| h.handles[3].socket = None),
        "an endpoint without a socket",
    );
    refused(
        &edited(&|h| h.handles[3].socket = Some(1)),
        "a socket named twice",
    );
    refused(
        &edited(&|h| h.handles[3].park = Some((1, 2))),
        "an endpoint with a key",
    );
    refused(
        &edited(&|h| h.messages.push((7, b"x".to_vec()))),
        "a message on a link no record names",
    );
    refused(
        &edited(&|h| h.messages = vec![(1, vec![0; MESSAGE_MAX as usize + 1])]),
        "a message past its bound",
    );
    refused(
        &edited(&|h| h.messages = vec![(1, Vec::new()); QUEUE_MESSAGES_MAX as usize + 1]),
        "a queue past its bound",
    );
    let mut many = section(&Handles::default());
    many[..4].copy_from_slice(&u32::MAX.to_le_bytes());
    refused(&many, "more records than a cell holds");
    let mut trailing = section(&base);
    trailing.push(0);
    refused(&trailing, "bytes left over");
    refused(&[0; 7], "cut");
    // A record of another type than a channel endpoint's.
    let mut b = exported(&base);
    let snap = Snapshot::from_bytes(b.clone(), Machine::Aarch64, crc32c).unwrap();
    let at = snap.sockets_at() + 8 + 4; // the first record, after the count
    assert_eq!(b[at..at + 3], [1, 2, 2], "Unix, sequenced packets, reset");
    b[at + 1] = 0; // a stream
    assert_eq!(
        Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c),
        Err(FormatError::BadHandles)
    );
    // A section longer than the bytes left.
    let mut b = good.clone();
    let snap = Snapshot::from_bytes(good.clone(), Machine::Aarch64, crc32c).unwrap();
    let at = snap.handles_at();
    b[at..at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(
        Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c),
        Err(FormatError::Truncated)
    );
}

/// Spec `snapshots`, "Snapshot upgrades" (design D20): a file a
/// version-11 kernel saved, recorded in `tests/data`, is upgraded to the
/// same bytes every time, which add no handle and no signal state; its tree section, pages,
/// files and sockets are as they were. Read directly it is refused, being
/// older than the previous version (version 13 made the kernel read 12
/// and 13 only, D20).
#[test]
fn version_11_file_upgrades_without_handles() {
    let v11 = include_bytes!("../tests/data/version-11.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v11[8..12].try_into().unwrap()), 11);
    let upgraded = upgrade(v11.clone(), crc32c).unwrap();
    assert_eq!(upgraded, upgrade(v11.clone(), crc32c).unwrap());
    assert_eq!(
        upgraded.len(),
        v11.len() + handles::EMPTY + 8 + tree::IDS + tree::CPU
    );
    assert_eq!(
        u32::from_le_bytes(upgraded[8..12].try_into().unwrap()),
        VERSION
    );
    assert_eq!(upgrade_file(v11.clone(), crc32c), Ok(upgraded.clone()));
    assert_eq!(
        Snapshot::from_bytes(v11.clone(), Machine::Aarch64, crc32c),
        Err(FormatError::Version(11))
    );
    let via = Snapshot::from_bytes(upgraded, Machine::Aarch64, crc32c).unwrap();
    assert!(!via.has_handles() && via.handles().is_empty());
    let t = via.tree();
    assert_eq!(t.spec.label.as_bytes(), b"tools.v1");
    assert_eq!((t.spec.weight, t.spec.cpus, t.generation), (250, 0b1100, 5));
    assert_eq!(via.pages(), 2);
    assert_eq!(via.sockets().len(), 1);
    let size = via.files().stat(None, b"/note").unwrap().size;
    assert_eq!(size, b"kept across versions".len() as u64);
    // A page count, or a files or sockets length, past its bytes:
    // refused, never a panic. Both sections are where the upgrade has them.
    let at = [16, via.files_at(), via.sockets_at()];
    for (i, at) in at.into_iter().enumerate() {
        let mut b = v11.clone();
        b[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            upgrade(sealed(b), crc32c),
            Err(FormatError::Truncated),
            "{i}"
        );
    }
}

/// Design D13, subtree snapshots: a bundle holds its members in order
/// with their parents and the links between them, through one encoding.
#[test]
fn handles_bundle_round_trip() {
    let h = every_kind();
    let (root, child) = (exported(&h), exported(&Handles::default()));
    let members = [(None, root), (Some(0), child.clone())];
    let b = bundle::encode(Machine::Aarch64, &members, crc32c);
    assert_eq!(b, bundle::encode(Machine::Aarch64, &members, crc32c));
    let out = bundle::decode(&b, Machine::Aarch64, crc32c).unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!((out[0].0, out[1].0), (None, Some(0)));
    assert_eq!(out[0].1.handles(), h);
    assert_eq!(out[1].1.export(&FakePhysicalMemory::new(), crc32c), child);
}

/// Design D13: a forged bundle is refused by name: its header, checksum,
/// member table, a member's snapshot, a link with no other end, the
/// messages of one end in two members.
#[test]
fn forged_handles_bundles_are_refused() {
    let m = Machine::Aarch64;
    let (one, none) = (exported(&every_kind()), exported(&Handles::default()));
    let enc = |members: &[(Option<u32>, Vec<u8>)]| bundle::encode(m, members, crc32c);
    let good = enc(&[(None, one.clone()), (Some(0), none.clone())]);
    let decode = |b: &[u8]| bundle::decode(b, m, crc32c).map(|_| ());
    let bundle = |e: FormatError| Err(BundleError::Bundle(e));
    assert_eq!(decode(&good[..10]), bundle(FormatError::Truncated));
    let mut magic = good.clone();
    magic[0] ^= 1;
    assert_eq!(decode(&sealed(magic)), bundle(FormatError::BadMagic));
    let mut version = good.clone();
    version[8] = 9;
    assert_eq!(decode(&sealed(version)), bundle(FormatError::Version(9)));
    assert_eq!(
        bundle::decode(&good, Machine::X86_64, crc32c).map(|_| ()),
        bundle(FormatError::Machine {
            expected: Machine::X86_64 as u16,
            found: Machine::Aarch64 as u16
        })
    );
    let mut sum = good.clone();
    sum[30] ^= 1;
    assert_eq!(decode(&sum), bundle(FormatError::Checksum));
    let mut count = good.clone();
    count[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(decode(&sealed(count)), bundle(FormatError::Truncated));
    let mut zero = good.clone();
    zero[16..20].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(decode(&sealed(zero)), bundle(FormatError::Truncated));
    let mut long = good.clone();
    long[24..32].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(decode(&sealed(long)), bundle(FormatError::Truncated));
    for parents in [[Some(0), Some(0)], [None, None], [None, Some(1)]] {
        let b = enc(&[(parents[0], one.clone()), (parents[1], none.clone())]);
        assert_eq!(decode(&b), bundle(FormatError::BadTree), "{parents:?}");
    }
    let mut member = enc(&[(None, one.clone())]);
    member[20 + 12 + 8] = 9; // the member's version
    assert_eq!(
        decode(&sealed(member)),
        Err(BundleError::Member(0, FormatError::Version(9)))
    );
    // Link 0's other end (1) held by no member.
    let mut alone = every_kind();
    alone.handles.remove(2);
    let b = enc(&[(None, exported(&alone))]);
    assert_eq!(decode(&b), bundle(FormatError::BadHandles));
    // The messages of link 0 in both members.
    let b = enc(&[(None, one.clone()), (Some(0), one)]);
    assert_eq!(decode(&b), bundle(FormatError::BadHandles));
    let mut trailing = good.clone();
    trailing.insert(good.len() - CHECKSUM, 0);
    assert_eq!(decode(&sealed(trailing)), bundle(FormatError::Truncated));
}

proptest! {
    /// Edits in the handles section, sealed: refused, or records that
    /// decode to valid values, each endpoint naming a socket record of its
    /// own (spec `snapshots`, loaded snapshots hold no authority).
    #[test]
    fn tampered_handles_sections_are_refused_or_contained(
        edits in prop::collection::vec((0usize..256, any::<u8>()), 1..4),
        cut in prop::option::weighted(0.1, 0usize..256),
    ) {
        let good = exported(&every_kind());
        let snap = Snapshot::from_bytes(good.clone(), Machine::Aarch64, crc32c).unwrap();
        let (at, tree) = (snap.handles_at(), snap.signals);
        let mut b = good;
        for (k, v) in edits {
            b[at + k % (tree - at)] = v;
        }
        if let Some(k) = cut {
            b.remove(at + k % (tree - at));
        }
        if let Ok(snap) = Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c) {
            let h = snap.handles();
            let records = snap.sockets();
            let mut named = vec![false; records.len()];
            for x in &h.handles {
                prop_assert!(x.label.as_bytes().len() <= rhizo_cap::limits::LABEL_MAX);
                match x.kind {
                    HandleKind::Cell => prop_assert!(x.socket.is_none() && x.park.is_some()),
                    HandleKind::Endpoint => {
                        let s = x.socket.unwrap() as usize;
                        prop_assert!(!core::mem::replace(&mut named[s], true));
                    }
                    // Its files hold no live mount point a view could name.
                    HandleKind::View | HandleKind::Volume { .. } => {
                        prop_assert!(false, "a view with no mount point")
                    }
                }
            }
            for (link, bytes) in &h.messages {
                prop_assert!(bytes.len() <= MESSAGE_MAX as usize);
                prop_assert!(h.handles.iter().any(|x| x.link == Some(*link)));
            }
        }
    }

    /// Random edits anywhere in a bundle, sealed or not: refused, or
    /// members that each decode (never a panic).
    #[test]
    fn tampered_handles_bundles_are_refused_or_contained(
        edits in prop::collection::vec((any::<usize>(), any::<u8>()), 1..4),
        seal in prop::bool::weighted(0.9),
    ) {
        let one = exported(&every_kind());
        let mut b = bundle::encode(Machine::Aarch64, &[(None, one)], crc32c);
        for (k, v) in edits {
            let k = k % b.len();
            b[k] = v;
        }
        let b = if seal { sealed(b) } else { b };
        if let Ok(members) = bundle::decode(&b, Machine::Aarch64, crc32c) {
            prop_assert_eq!(members[0].0, None);
            for (_, s) in &members {
                let _ = s.handles();
            }
        }
    }
}
