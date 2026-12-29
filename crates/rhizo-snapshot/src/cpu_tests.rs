//! The CPU profile in snapshots (format version 18, design D4 of
//! `add-cpu-profile`): the tree section's `cpu` part, recorded in place,
//! decoded in one way only, and added by the upgrade from version 17.

use super::*;
use proptest::prelude::*;
use rhizo_cell::cpu::{Features, Name, Profile, Seen, WORDS};
use rhizo_cell::space;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::Aarch64;

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);

/// `up`, an upgraded file, without its checksum and its signals section,
/// which is empty: the bytes version 21 had.
pub(crate) fn without_signals(up: &[u8]) -> Vec<u8> {
    let up = &up[..up.len() - CHECKSUM];
    let at = section_after(up, 3).unwrap();
    assert_eq!(up[at..at + 8], [0; 8], "no signal state");
    [&up[..at], &up[at + 8..]].concat()
}

/// Asserts that `up`, the upgrade of `old` (an exported file of version 11
/// or later, before 18), is `old` with the version changed and the parts
/// versions 19 and 18 add at the end of the tree section: no ids (16 zero
/// bytes) and the `cpu` part `host`, unrecorded (40 zero bytes), its
/// length raised by as much; and the empty signals section version 22 adds
/// before it. Nothing else differs.
pub(crate) fn only_tail_added(old: &[u8], up: &[u8]) {
    let (old, up) = (&old[..old.len() - CHECKSUM], &without_signals(up)[..]);
    let tail = tree::IDS + tree::CPU;
    assert_eq!(up.len(), old.len() + tail);
    assert_eq!(up[..8], old[..8]);
    assert_eq!(u32::from_le_bytes(up[8..12].try_into().unwrap()), VERSION);
    let at = section_after(old, 3).unwrap();
    assert_eq!(up[12..at], old[12..at]);
    assert_eq!(u64_at(up, at), u64_at(old, at) + tail as u64);
    assert_eq!(up[at + 8..old.len()], old[at + 8..]);
    assert!(up[old.len()..].iter().all(|&b| b == 0));
}

fn sealed(mut bytes: Vec<u8>) -> Vec<u8> {
    let end = bytes.len() - CHECKSUM;
    let sum = crc32c(&bytes[..end]);
    bytes[end..].copy_from_slice(&sum.to_le_bytes());
    bytes
}

/// A one-page cell of profile `cpu` captured, and the memory it is in.
fn snapshot(cpu: Profile) -> (Snapshot, FakePhysicalMemory) {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(64));
    let mut tlb = RecordingTlb::default();
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, 0x60_0000, 0x1000, RW).unwrap();
    let mut c = Cell::new(3, pt.root(), 0x40_0000, 0x7fff_0000, 0x61_0000);
    c.cpu = cpu;
    let snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        |_, _, _| unreachable!("nothing shared"),
        false,
        0,
    );
    (snap, mem)
}

fn seen() -> impl Strategy<Value = Seen> {
    (
        prop_oneof![Just(Name::Host), Just(Name::Baseline)],
        prop::option::of(prop::array::uniform8(any::<u32>())),
    )
        .prop_map(|(name, words)| Seen {
            name,
            features: words.map(Features),
        })
}

/// A capture writes the cell's profile with its features unrecorded: only
/// the kernel holds what a profile shows, and records it (`set_cpu`).
#[test]
fn capture_writes_the_profile_unrecorded() {
    let baseline = Profile {
        name: Name::Baseline,
        view: 3,
    };
    for (profile, name) in [(Profile::HOST, Name::Host), (baseline, Name::Baseline)] {
        let (snap, _) = snapshot(profile);
        assert_eq!(
            snap.cpu(),
            Seen {
                name,
                features: None
            }
        );
        assert_eq!(snap.tree().cpu, snap.cpu());
    }
}

proptest! {
    /// Spec `snapshots`, "CPU profile in snapshots": a profile recorded in
    /// place comes back through export and decoding, in its section and
    /// read in place; the snapshot does not grow, and its tree section
    /// encodes to the same bytes (one encoding per profile).
    #[test]
    fn recorded_profile_round_trips(cpu in seen()) {
        let (mut snap, mem) = snapshot(Profile::HOST);
        let len = snap.bytes.len();
        snap.set_cpu(cpu);
        prop_assert_eq!(snap.bytes.len(), len);
        let back = Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
        prop_assert_eq!(back.cpu(), cpu);
        prop_assert_eq!(back.cpu_name(), cpu.name);
        let t = back.tree();
        prop_assert_eq!(t.cpu, cpu);
        let mut b = Vec::new();
        tree::encode(&t, &mut b);
        prop_assert_eq!(&b[..], &back.bytes[back.tree_at()..]);
        // Policies set after it keep it.
        snap.set_tree(&rhizo_cap::Spec::default());
        prop_assert_eq!(snap.cpu(), cpu);
    }
}

/// Spec `snapshots`: a `cpu` part that does not decode is refused, each
/// edit sealed again: an unknown profile, an unknown recorded mark, a
/// reserved byte, words with the profile unrecorded, a part cut short.
#[test]
fn forged_cpu_parts_are_refused() {
    let (mut snap, mem) = snapshot(Profile::HOST);
    snap.set_cpu(Seen {
        name: Name::Baseline,
        features: Some(Features([1; WORDS])),
    });
    let bytes = snap.export(&mem, crc32c);
    let cpu = bytes.len() - CHECKSUM - tree::CPU;
    let refused = |b: Vec<u8>, what: &str| {
        let r = Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c);
        assert!(
            matches!(r, Err(FormatError::BadTree | FormatError::Truncated)),
            "{what}: {:?}",
            r.map(|s| s.cpu())
        );
    };
    for (at, value, what) in [
        (cpu, 2, "a profile"),
        (cpu + 1, 2, "a recorded mark"),
        (cpu + 2, 1, "the first reserved byte"),
        (cpu + 7, 1, "the last reserved byte"),
    ] {
        let mut b = bytes.clone();
        b[at] = value;
        refused(b, what);
    }
    // Unrecorded, the words left.
    let mut b = bytes.clone();
    b[cpu + 1] = 0;
    refused(b, "words, unrecorded");
    // Without its last word, the section's length lowered with it.
    let at = snap.tree_at();
    let mut b = bytes;
    let len = u64_at(&b, at) - 4;
    b[at..at + 8].copy_from_slice(&len.to_le_bytes());
    b.drain(cpu + tree::CPU - 4..cpu + tree::CPU);
    refused(b, "a part cut short");
}

/// Spec `snapshots`, "A version-17 file" (design D4 and D20): a file a
/// version-17 kernel saved (a cell with a file, five endpoint sockets,
/// two model sessions with turns and answers waiting and a module policy),
/// recorded in `tests/data`, upgrades to bytes that differ only in the
/// version, no ids (version 19) and the `cpu` part: `host`, its features
/// unrecorded. Read directly it is refused, being older than the previous
/// version (D20); upgraded it loads as before, and everything else reads
/// as it was. A version-16 file goes through every step; a damaged
/// version-17 file is refused before conversion.
#[test]
fn version_17_file_upgrades() {
    let v17 = include_bytes!("../tests/data/version-17.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v17[8..12].try_into().unwrap()), 17);
    let upgraded = upgrade(v17.clone(), crc32c).unwrap();
    only_tail_added(&v17, &upgraded);
    assert_eq!(upgrade(upgraded.clone(), crc32c), Ok(upgraded.clone()));
    assert_eq!(upgrade_file(v17.clone(), crc32c), Ok(upgraded.clone()));
    assert_eq!(
        Snapshot::from_bytes(v17.clone(), Machine::Aarch64, crc32c),
        Err(FormatError::Version(17))
    );
    let via = Snapshot::from_bytes(upgraded, Machine::Aarch64, crc32c).unwrap();
    assert_eq!(via.cpu(), Seen::default());
    let h = via.handles();
    assert_eq!(h.sessions.len(), 2);
    assert_eq!(h.sessions[0].turns.len(), 2);
    assert_eq!(h.sessions[0].answers.len(), 1);
    let t = via.tree();
    assert_eq!(t.spec.label.as_bytes(), b"agent.v17");
    assert!(!t.spec.modules.is_empty());
    let size = via.files().stat(None, b"/data/note").unwrap().size;
    assert_eq!(size, b"kept across versions".len() as u64);
    let v16 = include_bytes!("../tests/data/version-16.rhz").to_vec();
    let up = upgrade(v16, crc32c).unwrap();
    assert_eq!(u32::from_le_bytes(up[8..12].try_into().unwrap()), VERSION);
    let mut bad = v17;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}
