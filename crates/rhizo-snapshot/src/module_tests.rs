//! Format version 14: the module policy in the tree section (spec
//! `snapshots` of `add-cell-modules`, module policy in snapshots; design
//! D7 and D20 of `add-cell-hierarchy`).

use super::*;
use proptest::prelude::*;
use rhizo_cap::limits::{LABEL_MAX, MODULE_ENTRIES_MAX};
use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy};
use rhizo_cap::{Egress, Label, Limits, Spec};
use rhizo_cell::space;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::Aarch64;

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);

fn entry(module: &[u8], version: &[u8], ask: bool) -> Entry {
    Entry {
        module: Label::new(module).unwrap(),
        version: Label::new(version).unwrap(),
        caps: Caps {
            memory: 64 << 20,
            cpu_ns: u64::MAX,
            sockets: 2,
        },
        ask,
        egress_granted: !ask,
        unsigned: ask,
    }
}

/// An agent's policy: a budget, its parent as approver, two entries.
fn agent_policy() -> Policy {
    let budget = Budget {
        children: 2,
        memory: 256 << 20,
        cpu_ns: 60_000_000_000,
        sockets: 4,
    };
    let entries = [entry(b"python", b"3.13", false), entry(b"numpy", b"", true)];
    Policy::new(budget, Approver::Parent, &entries).unwrap()
}

/// A one-page cell's snapshot, its tree section set to `spec`.
fn snapshot(spec: &Spec) -> (Snapshot, FakePhysicalMemory) {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(64));
    let mut tlb = RecordingTlb::default();
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, 0x60_0000, 0x1000, RW).unwrap();
    let c = Cell::new(3, pt.root(), 0x40_0000, 0x7fff_0000, 0x61_0000);
    let mut snap = Snapshot::capture::<Aarch64>(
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
        |_, _| unreachable!("nothing shared"),
        false,
    );
    snap.set_tree(spec);
    (snap, mem)
}

fn exported(spec: &Spec) -> Vec<u8> {
    let (snap, mem) = snapshot(spec);
    snap.export(&mem, crc32c)
}

/// `bytes` with its last four bytes the checksum of the rest.
fn sealed(mut bytes: Vec<u8>) -> Vec<u8> {
    let end = bytes.len() - CHECKSUM;
    let sum = crc32c(&bytes[..end]);
    bytes[end..].copy_from_slice(&sum.to_le_bytes());
    bytes
}

/// Spec `snapshots`, "Policy across suspend": a snapshot holds the cell's
/// module policy (budget, approver, entries with their caps and flags)
/// through export and from_bytes, with one encoding; the empty policy
/// takes no byte past the section of version 13.
#[test]
fn module_policy_round_trip() {
    let spec = Spec {
        modules: agent_policy(),
        label: Label::new(b"agent").unwrap(),
        ceiling: Some(Egress::None),
        ..Spec::default()
    };
    let bytes = exported(&spec);
    assert_eq!(bytes, exported(&spec), "deterministic");
    let loaded = Snapshot::from_bytes(bytes.clone(), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(loaded.tree().spec, spec);
    let mut again = Snapshot::from_bytes(bytes.clone(), Machine::Aarch64, crc32c).unwrap();
    again.set_tree(&spec);
    assert_eq!(again, loaded, "the same bytes");
    // The empty policy: the section is as long as without modules.
    let empty = exported(&Spec {
        label: Label::new(b"agent").unwrap(),
        ..Spec::default()
    });
    let entries_len: usize = agent_policy()
        .entries()
        .iter()
        .map(|e| 24 + e.module.as_bytes().len() + e.version.as_bytes().len())
        .sum();
    assert_eq!(bytes.len() - empty.len(), 24 + entries_len);
    let back = Snapshot::from_bytes(empty, Machine::Aarch64, crc32c).unwrap();
    assert!(back.tree().spec.modules.is_empty());
}

fn label() -> impl Strategy<Value = Label> {
    proptest::collection::vec(
        prop_oneof![Just(b'a'), Just(b'Z'), Just(b'7'), Just(b'.'), Just(b'-')],
        0..=LABEL_MAX,
    )
    .prop_map(|b| Label::new(&b).unwrap())
}

fn policy() -> impl Strategy<Value = Policy> {
    let entry = (
        label(),
        label(),
        any::<(u64, u64, u32)>(),
        any::<(bool, bool, bool)>(),
    )
        .prop_map(
            |(module, version, (memory, cpu_ns, sockets), flags)| Entry {
                module,
                version,
                caps: Caps {
                    memory,
                    cpu_ns,
                    sockets,
                },
                ask: flags.0,
                egress_granted: flags.1,
                unsigned: flags.2,
            },
        );
    (
        any::<(u32, u64, u64, u32)>(),
        any::<bool>(),
        proptest::collection::vec(entry, 0..=MODULE_ENTRIES_MAX),
    )
        .prop_map(|((children, memory, cpu_ns, sockets), host, entries)| {
            let budget = Budget {
                children,
                memory,
                cpu_ns,
                sockets,
            };
            let approver = if host {
                Approver::Host
            } else {
                Approver::Parent
            };
            Policy::new(budget, approver, &entries).unwrap()
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Every module policy reads back as it was written, and its section
    /// decodes in one way only: every encoding decodes to a policy that
    /// encodes to the same bytes.
    #[test]
    fn module_policy_section_round_trips(modules in policy()) {
        let state = TreeState {
            spec: Spec { modules, ceiling: Some(Egress::None), ..Spec::default() },
            pid: 2,
            generation: 1,
            exposed: false,
            wiped: Vec::new(),
            cpu: rhizo_cell::cpu::Seen::default(),
            export_id: 0,
            since: 0,
        };
        let mut b = Vec::new();
        tree::encode(&state, &mut b);
        prop_assert!(b.len() <= tree::SECTION_MAX);
        let back = tree::decode(&b[8..]).unwrap();
        prop_assert_eq!(&back, &state);
    }
}

/// Spec `snapshots` (`add-cell-modules`): a snapshot loaded from bytes
/// gets its module policy intersected with what its new parent allows: a
/// root, placed with the empty policy, may add no module; under a parent
/// allowing less, the policy is within the parent's.
#[test]
fn module_policy_placed_within_the_parents() {
    let spec = Spec {
        modules: agent_policy(),
        ..Spec::default()
    };
    let loaded = Snapshot::from_bytes(exported(&spec), Machine::Aarch64, crc32c).unwrap();
    let none = Egress::None;
    let most = Limits::UNLIMITED;
    let root = loaded.placed(&none, &none, &Policy::EMPTY, most).unwrap();
    assert!(root.modules.is_empty());
    let parent = Policy::new(
        Budget {
            children: 1,
            memory: 64 << 20,
            cpu_ns: u64::MAX,
            sockets: 0,
        },
        Approver::Host,
        &[entry(b"python", b"3", true)],
    )
    .unwrap();
    let placed = loaded.placed(&none, &none, &parent, most).unwrap();
    assert!(placed.modules.within(&parent));
    assert!(placed.modules.within(&agent_policy()));
    assert_eq!(placed.modules.approver(), Approver::Host);
    assert_eq!(placed.modules.budget().children, 1);
    let e = placed.modules.entries();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].version.as_bytes(), b"3.13");
    assert!(e[0].ask && !e[0].egress_granted);
}

/// Spec `snapshots`: a module policy that does not decode is refused, each
/// edit sealed again: an unknown kind or approver, an empty policy written
/// with an approver, entries or as kind 1, unknown flags, a nonzero
/// padding byte, a label byte, a label or an entry past the section, a
/// byte after it.
#[test]
fn forged_module_policy_is_refused() {
    let spec = Spec {
        modules: agent_policy(),
        ..Spec::default()
    };
    let (snap, mem) = snapshot(&spec);
    let bytes = snap.export(&mem, crc32c);
    let fixed = snap.tree_at() + 8;
    let modules = bytes.len() - CHECKSUM - tree::IDS - tree::CPU - (24 + 24 + 6 + 4 + 24 + 5);
    let refused = |b: Vec<u8>, what: &str| {
        let r = Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c);
        assert!(
            matches!(r, Err(FormatError::BadTree | FormatError::Truncated)),
            "{what}: {:?}",
            r.map(|s| s.tree())
        );
    };
    for (at, value, what) in [
        (fixed + 60, 2, "a module policy kind"),
        (fixed + 61, 2, "an approver"),
        (fixed + 62, 3, "more entries than written"),
        (fixed + 62, 1, "fewer entries than written"),
        (fixed + 63, 1, "the reserved byte"),
        (modules + 24 + 22, 8, "an entry's flags"),
        (modules + 24 + 23, 1, "an entry's padding"),
        (modules + 24 + 20, 200, "a module label past the section"),
        (modules + 24 + 24, b' ', "a module label byte"),
    ] {
        let mut b = bytes.clone();
        b[at] = value;
        refused(b, what);
    }
    // Kind 0 with the policy's bytes after it.
    let mut b = bytes.clone();
    b[fixed + 60..fixed + 63].copy_from_slice(&[0, 0, 0]);
    refused(b, "kind 0 with a policy");
    // A byte after the last entry, the section's length raised with it.
    let mut b = bytes.clone();
    let len = u64_at(&b, snap.tree_at()) + 1;
    b[snap.tree_at()..snap.tree_at() + 8].copy_from_slice(&len.to_le_bytes());
    b.insert(bytes.len() - CHECKSUM - tree::CPU, 0);
    refused(b, "a byte past the last entry");
    // The empty policy written as kind 1: a zero budget, the host, no
    // entry.
    let (empty, mem) = snapshot(&Spec::default());
    let e = empty.export(&mem, crc32c);
    // The empty policy with an approver or an entry count.
    for (at, what) in [(61, "kind 0, parent"), (62, "kind 0, an entry")] {
        let mut b = e.clone();
        b[empty.tree_at() + 8 + at] = 1;
        refused(b, what);
    }
    let mut b = e[..e.len() - CHECKSUM].to_vec();
    let len = u64_at(&b, empty.tree_at()) + 24;
    b[empty.tree_at()..empty.tree_at() + 8].copy_from_slice(&len.to_le_bytes());
    b[empty.tree_at() + 8 + 60] = 1;
    let cpu = b.len() - tree::CPU;
    b.splice(cpu..cpu, [0; 24]);
    b.extend_from_slice(&[0; CHECKSUM]);
    refused(b, "the empty policy as kind 1");
}

/// Spec `snapshots`, "Snapshot upgrades" (design D20): a file a version-13
/// kernel saved (a cell with a file, view handles, a snapshot view and
/// live mounts), recorded in `tests/data`, upgrades to bytes that differ
/// only in the version and the `cpu` part version 18 adds: it gets the empty module policy, and everything
/// else reads as it was. Read directly it is refused, being older than the
/// previous version (version 15 made the kernel read 14 and 15 only,
/// D20). A version-12 file goes through every step; a damaged version-13
/// file is refused before conversion.
#[test]
fn version_13_file_upgrades() {
    let v13 = include_bytes!("../tests/data/version-13.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v13[8..12].try_into().unwrap()), 13);
    let upgraded = upgrade(v13.clone(), crc32c).unwrap();
    super::cpu_tests::only_tail_added(&v13, &upgraded);
    assert_eq!(
        u32::from_le_bytes(upgraded[8..12].try_into().unwrap()),
        VERSION
    );
    assert_eq!(upgrade_file(v13.clone(), crc32c), Ok(upgraded.clone()));
    assert_eq!(
        Snapshot::from_bytes(v13.clone(), Machine::Aarch64, crc32c),
        Err(FormatError::Version(13))
    );
    let via = Snapshot::from_bytes(upgraded, Machine::Aarch64, crc32c).unwrap();
    let t = via.tree();
    assert!(t.spec.modules.is_empty());
    assert_eq!(t.spec.label.as_bytes(), b"agent.v13");
    let h = via.handles();
    assert_eq!(h.handles.len(), 2);
    assert!(h.handles.iter().all(|x| x.kind == HandleKind::View));
    let files = via.files();
    let size = files.stat(None, b"/data/note").unwrap().size;
    assert_eq!(size, b"kept across versions".len() as u64);
    assert_eq!(files.detached().len(), 2, "its live mounts");
    let v12 = include_bytes!("../tests/data/version-12.rhz").to_vec();
    let up = upgrade(v12, crc32c).unwrap();
    assert_eq!(u32::from_le_bytes(up[8..12].try_into().unwrap()), VERSION);
    let mut bad = v13;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}
