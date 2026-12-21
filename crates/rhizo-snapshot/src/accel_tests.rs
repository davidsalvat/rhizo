//! Format version 15: the cell's model sessions in the handles section
//! (spec `snapshots`, accelerator section; design D10 of
//! `add-accelerators`).

use super::handle_tests::{endpoint_record, every_kind, section, with_section};
use super::*;
use proptest::prelude::*;
use rhizo_cap::Label;
use rhizo_cell::space;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::Aarch64;

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);

/// Where the cell's two pages are; the second holds a session's KV.
const PAGE: u64 = 0x60_0000;
const KV: u64 = 0x60_1000;

fn session(label: &[u8], socket: u32, tokens: Vec<u32>, kv: Vec<u64>) -> Session {
    Session {
        label: Label::new(label).unwrap(),
        socket,
        model: [7; 32],
        temperature: 700,
        seed: 0x5eed,
        tokens,
        kv,
        turns: Vec::new(),
        answers: Vec::new(),
    }
}

/// Two sessions, one with a KV page, on sockets 3 and 4, beside the
/// handles of every kind (sockets 0 to 2).
fn two_sessions() -> Handles {
    Handles {
        sessions: vec![
            session(b"chat", 3, (0..4096).collect(), vec![KV]),
            session(b"gpu", 4, vec![1, 2, 3], Vec::new()),
        ],
        ..every_kind()
    }
}

/// The exported bytes of a two-page cell holding five endpoint sockets
/// (descriptors 0 to 4) and `handles`.
fn exported(handles: &Handles) -> Vec<u8> {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(64));
    let mut tlb = RecordingTlb::default();
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, PAGE, 0x2000, RW).unwrap();
    let c = Cell::new(3, pt.root(), 0x40_0000, 0x7fff_0000, 0x61_0000);
    let mut fs = Fs::new();
    for h in 0..5 {
        fs.socket_fd(h, false, false).unwrap();
    }
    let records = [0; 5].map(|_| endpoint_record());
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
        |_, _| unreachable!("nothing shared"),
        false,
    );
    snap.export(&mem, crc32c)
}

/// Spec `snapshots`, "Round trip": two sessions, their labels, sockets,
/// models, sampling state, tokens and KV pages, come back through export
/// and decoding, with one encoding. A KV page is referred to by address:
/// the section grows by the session records alone, never by the page. A
/// cell with no session writes its section as version 14 did.
#[test]
fn accel_section_round_trip() {
    let h = two_sessions();
    let bytes = exported(&h);
    assert_eq!(bytes, exported(&h), "deterministic");
    let snap = Snapshot::from_bytes(bytes.clone(), Machine::Aarch64, crc32c).unwrap();
    assert!(snap.has_handles());
    assert_eq!(snap.handles(), h);
    let none = exported(&every_kind());
    let records = 4 + (57 + 4 + 4 * 4096 + 8) + (57 + 3 + 4 * 3);
    assert_eq!(
        bytes.len() - none.len(),
        records,
        "the KV page is not copied"
    );
    // Without a session, the section ends after its messages.
    let mut v14 = Vec::new();
    handles::encode(&every_kind(), &mut v14);
    assert_eq!(section(&every_kind()), v14[8..]);
    let only = Handles {
        sessions: vec![session(b"chat", 0, vec![9], Vec::new())],
        ..Handles::default()
    };
    let snap = Snapshot::from_bytes(exported(&only), Machine::Aarch64, crc32c).unwrap();
    assert!(snap.has_handles(), "a session alone");
    assert_eq!(snap.handles(), only);
}

/// Spec `snapshots`, "Snapshot upgrades" (design D20): a file a version-14
/// kernel saved (a cell with a file, handles of every kind and a module
/// policy), recorded in `tests/data`, upgrades to bytes that differ only
/// in the version: it has no session, and everything else reads as it
/// was. Read directly it is refused, being older than the previous
/// version (version 16 made the kernel read 15 and 16 only, D20; version
/// 17, 16 and 17). A
/// version-13 file goes through every step; a damaged version-14 file is
/// refused before conversion.
#[test]
fn version_14_has_no_sessions() {
    let v14 = include_bytes!("../tests/data/version-14.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v14[8..12].try_into().unwrap()), 14);
    let upgraded = upgrade(v14.clone(), crc32c).unwrap();
    assert_eq!(upgraded.len(), v14.len());
    assert_eq!(upgraded[..8], v14[..8]);
    assert_eq!(
        upgraded[12..upgraded.len() - CHECKSUM],
        v14[12..v14.len() - CHECKSUM]
    );
    assert_eq!(
        u32::from_le_bytes(upgraded[8..12].try_into().unwrap()),
        VERSION
    );
    assert_eq!(upgrade_file(v14.clone(), crc32c), Ok(upgraded.clone()));
    assert_eq!(
        Snapshot::from_bytes(v14.clone(), Machine::Aarch64, crc32c),
        Err(FormatError::Version(14))
    );
    let via = Snapshot::from_bytes(upgraded, Machine::Aarch64, crc32c).unwrap();
    let h = via.handles();
    assert!(h.sessions.is_empty());
    assert_eq!(h, every_kind());
    let t = via.tree();
    assert_eq!(t.spec.label.as_bytes(), b"agent.v14");
    assert!(!t.spec.modules.is_empty());
    let size = via.files().stat(None, b"/data/note").unwrap().size;
    assert_eq!(size, b"kept across versions".len() as u64);
    let v13 = include_bytes!("../tests/data/version-13.rhz").to_vec();
    let up = upgrade(v13, crc32c).unwrap();
    assert_eq!(u32::from_le_bytes(up[8..12].try_into().unwrap()), VERSION);
    let mut bad = v14;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}

/// Spec `snapshots`, "Forged session": a loaded snapshot's sessions are
/// kept only under the labels the host binds to handles it holds; the
/// others read as closed, their KV pages dropped with them. With no
/// binding, none is left for the broker to hear of.
#[test]
fn loaded_sessions_need_a_binding() {
    let bytes = exported(&two_sessions());
    let snap = Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c).unwrap();
    let mut h = snap.handles();
    h.keep_bound_sessions(|label| label == b"gpu");
    assert_eq!(h.sessions.len(), 1);
    assert_eq!(h.sessions[0].label.as_bytes(), b"gpu");
    assert!(
        h.sessions.iter().all(|s| s.kv.is_empty()),
        "chat's KV dropped"
    );
    assert_eq!(h.handles, every_kind().handles, "the handles untouched");
    let mut none = snap.handles();
    none.keep_bound_sessions(|_| false);
    assert!(none.sessions.is_empty());
}

/// Hostile sessions are refused: a count of 0 (no session is written as
/// none), an empty label, a missing socket record or one named twice (by
/// a handle or another session), a KV address that is no page record or
/// out of order, more tokens than the bytes hold, bytes left over.
#[test]
fn forged_accel_sections_are_refused() {
    let good = exported(&two_sessions());
    let refused = |h: &Handles, what: &str| {
        let b = with_section(&good, &section(h));
        assert_eq!(
            Snapshot::from_bytes(b, Machine::Aarch64, crc32c).map(|_| ()),
            Err(FormatError::BadHandles),
            "{what}"
        );
    };
    let with = |s: Session| Handles {
        sessions: vec![s],
        ..every_kind()
    };
    refused(&with(session(b"chat", 5, vec![], vec![])), "no socket 5");
    refused(
        &with(session(b"chat", 0, vec![], vec![])),
        "a handle's socket",
    );
    refused(
        &with(session(b"chat", 3, vec![], vec![KV + 8])),
        "not a page",
    );
    refused(
        &with(session(b"chat", 3, vec![], vec![KV, PAGE])),
        "out of order",
    );
    refused(&with(session(b"chat", 3, vec![], vec![KV, KV])), "twice");
    let mut twice = two_sessions();
    twice.sessions[1].socket = 3;
    refused(&twice, "one socket, two sessions");
    let mut empty = Handles {
        sessions: vec![session(b"x", 3, vec![], vec![])],
        ..every_kind()
    };
    empty.sessions[0].label = Label::default();
    refused(&empty, "an empty label");
    // By hand: a count of 0, too many tokens, bytes left over.
    let base = section(&every_kind());
    for (tail, what) in [
        (0u32.to_le_bytes().to_vec(), "count 0"),
        (
            u32::MAX.to_le_bytes().to_vec(),
            "count past the descriptors",
        ),
    ] {
        let mut b = base.clone();
        b.extend_from_slice(&tail);
        let bytes = with_section(&good, &b);
        let r = Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c);
        assert_eq!(r.map(|_| ()), Err(FormatError::BadHandles), "{what}");
    }
    let one = section(&with(session(b"chat", 3, vec![1], vec![])));
    let at = base.len() + 4 + 1 + 4 + 32 + 4 + 8;
    let mut b = one.clone();
    b[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    let r = Snapshot::from_bytes(with_section(&good, &b), Machine::Aarch64, crc32c);
    assert_eq!(r.map(|_| ()), Err(FormatError::BadHandles), "tokens");
    let mut b = one;
    b.push(0);
    let r = Snapshot::from_bytes(with_section(&good, &b), Machine::Aarch64, crc32c);
    assert_eq!(r.map(|_| ()), Err(FormatError::BadHandles), "left over");
}

proptest! {
    /// Sessions of any labels, models, sampling state, tokens, KV pages
    /// and waiting turns and answers round-trip.
    #[test]
    fn accel_sessions_round_trip(
        label in prop::collection::vec(b'a'..=b'z', 1..=rhizo_cap::limits::LABEL_MAX),
        model in any::<[u8; 32]>(),
        temperature in any::<u32>(),
        seed in any::<u64>(),
        tokens in prop::collection::vec(any::<u32>(), 0..64),
        kv in prop::bool::ANY,
        turns in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..64), 0..4),
        answers in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..64), 0..4),
    ) {
        let s = Session {
            label: Label::new(&label).unwrap(),
            socket: 4,
            model,
            temperature,
            seed,
            tokens,
            kv: if kv { vec![PAGE, KV] } else { Vec::new() },
            turns,
            answers,
        };
        let h = Handles { sessions: vec![s], ..every_kind() };
        let snap = Snapshot::from_bytes(exported(&h), Machine::Aarch64, crc32c).unwrap();
        prop_assert_eq!(snap.handles(), h);
    }

    /// Any bytes after a section's messages, sealed: refused, or sessions
    /// that each name a socket record of their own and page records,
    /// never a panic (spec `snapshots`, loaded snapshots carry no
    /// authority).
    #[test]
    fn tampered_accel_sections_are_refused_or_contained(
        tail in prop::collection::vec(any::<u8>(), 1..256),
        edits in prop::collection::vec((any::<usize>(), any::<u8>()), 0..4),
    ) {
        let good = exported(&two_sessions());
        let mut b = section(&every_kind());
        b.extend_from_slice(&tail);
        let mut s = section(&two_sessions());
        for (k, v) in edits {
            let k = k % s.len();
            s[k] = v;
        }
        for body in [b, s] {
            let bytes = with_section(&good, &body);
            if let Ok(snap) = Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c) {
                let h = snap.handles();
                let mut named = vec![false; snap.sockets().len()];
                let sockets = h
                    .handles
                    .iter()
                    .filter_map(|x| x.socket)
                    .chain(h.sessions.iter().map(|x| x.socket));
                for s in sockets {
                    prop_assert!(!core::mem::replace(&mut named[s as usize], true));
                }
                for x in &h.sessions {
                    prop_assert!(!x.label.as_bytes().is_empty());
                    prop_assert!(x.kv.iter().all(|&v| v == PAGE || v == KV));
                }
            }
        }
    }
}

/// Two sessions, the first with two turns and an answer waiting, the
/// second with an answer (format version 17).
fn queued_sessions() -> Handles {
    let mut h = two_sessions();
    h.sessions[0].turns = vec![vec![8, 0, 0, 0, 1, 0, 0, 0], vec![4, 0, 0, 0]];
    h.sessions[0].answers = vec![vec![0, 0, 0, 0, 9, 0, 0, 0]];
    h.sessions[1].answers = vec![vec![5, 0, 0, 0]];
    h
}

/// Spec `snapshots`, "Round trip" (version 17): the turns a session's
/// kernel had not answered and the answers its cell had not read come
/// back in order, with one encoding; a cell whose sessions have none
/// writes its section as version 16 did.
#[test]
fn session_queues_round_trip() {
    let h = queued_sessions();
    let bytes = exported(&h);
    let snap = Snapshot::from_bytes(bytes.clone(), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(snap.handles(), h);
    let plain = exported(&two_sessions());
    let messages = 8 + 4 + 8 + 4;
    assert_eq!(bytes.len() - plain.len(), 4 + 4 * 9 + messages);
    let mut v16 = Vec::new();
    handles::encode(&two_sessions(), &mut v16);
    assert_eq!(
        section(&two_sessions()),
        v16[8..],
        "no queue: as version 16"
    );
}

/// Hostile queues are refused, never a panic: a count of 0 or past what
/// the bytes hold, a message on a session that does not exist or of
/// another way, out of order, past a message's bound, more messages or
/// bytes than a queue holds, a length past the bytes.
#[test]
fn forged_session_queues_are_refused() {
    use rhizo_cap::limits::{MESSAGE_MAX, QUEUE_BYTES_MAX, QUEUE_MESSAGES_MAX};
    let good = exported(&two_sessions());
    let base = section(&two_sessions());
    let message = |session: u32, way: u8, bytes: &[u8]| {
        let mut m = session.to_le_bytes().to_vec();
        m.push(way);
        m.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        m.extend_from_slice(bytes);
        m
    };
    let queues = |messages: &[Vec<u8>]| {
        let mut b = base.clone();
        b.extend_from_slice(&(messages.len() as u32).to_le_bytes());
        b.extend(messages.iter().flatten());
        b
    };
    let read = |b: &[u8]| Snapshot::from_bytes(with_section(&good, b), Machine::Aarch64, crc32c);
    let refused = |b: Vec<u8>, what: &str| {
        assert_eq!(read(&b).map(|_| ()), Err(FormatError::BadHandles), "{what}");
    };
    assert!(
        read(&queues(&[message(1, 1, &[1])])).is_ok(),
        "the base case"
    );
    refused(queues(&[]), "count 0");
    let mut b = queues(&[message(0, 0, &[1])]);
    let at = base.len();
    b[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    refused(b, "count past the bytes");
    refused(queues(&[message(2, 0, &[1])]), "a turn on no session");
    refused(queues(&[message(0, 2, &[1])]), "way 2");
    refused(
        queues(&[message(1, 0, &[1]), message(0, 0, &[1])]),
        "sessions out of order",
    );
    refused(
        queues(&[message(0, 1, &[1]), message(0, 0, &[1])]),
        "ways out of order",
    );
    let big = vec![0u8; MESSAGE_MAX as usize + 1];
    refused(queues(&[message(0, 0, &big)]), "past a message's bound");
    let many: Vec<_> = (0..=QUEUE_MESSAGES_MAX)
        .map(|_| message(0, 0, &[1]))
        .collect();
    refused(queues(&many), "past a queue's messages");
    let full = vec![0u8; MESSAGE_MAX as usize];
    let n = QUEUE_BYTES_MAX / MESSAGE_MAX;
    let fits: Vec<_> = (0..n).map(|_| message(0, 1, &full)).collect();
    assert!(read(&queues(&fits)).is_ok(), "a full queue");
    let past: Vec<_> = (0..n)
        .map(|_| message(0, 1, &full))
        .chain([message(0, 1, &[1])])
        .collect();
    refused(queues(&past), "past a queue's bytes");
    let mut b = queues(&[message(0, 0, &[1, 2])]);
    b.pop();
    refused(b, "a length past the bytes");
}

proptest! {
    /// Any bytes after a section's sessions, sealed: refused, or queues on
    /// sessions that exist within their bounds, never a panic.
    #[test]
    fn tampered_session_queues_are_refused_or_contained(
        tail in prop::collection::vec(any::<u8>(), 1..256),
        edits in prop::collection::vec((any::<usize>(), any::<u8>()), 0..4),
    ) {
        let good = exported(&two_sessions());
        let mut b = section(&two_sessions());
        b.extend_from_slice(&tail);
        let mut s = section(&queued_sessions());
        for (k, v) in edits {
            let k = k % s.len();
            s[k] = v;
        }
        for body in [b, s] {
            let bytes = with_section(&good, &body);
            if let Ok(snap) = Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c) {
                for x in &snap.handles().sessions {
                    for q in [&x.turns, &x.answers] {
                        prop_assert!(q.len() <= rhizo_cap::limits::QUEUE_MESSAGES_MAX as usize);
                        let bytes: usize = q.iter().map(Vec::len).sum();
                        prop_assert!(bytes <= rhizo_cap::limits::QUEUE_BYTES_MAX as usize);
                    }
                }
            }
        }
    }
}

/// Spec `snapshots`, "Snapshot upgrades" (design D20): a file a version-16
/// kernel saved (a cell with a file, handles of every kind, two model
/// sessions and a module policy), recorded in `tests/data`, reads as its
/// upgrade, which changes only the version: its sessions have no turn or
/// answer waiting, and everything else reads as it was. A version-15 file
/// goes through both steps; a damaged version-16 file is refused before
/// conversion.
#[test]
fn version_16_has_no_session_queues() {
    let v16 = include_bytes!("../tests/data/version-16.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v16[8..12].try_into().unwrap()), PREVIOUS);
    let upgraded = upgrade(v16.clone(), crc32c).unwrap();
    assert_eq!(upgraded.len(), v16.len());
    assert_eq!(upgraded[..8], v16[..8]);
    assert_eq!(
        upgraded[12..upgraded.len() - CHECKSUM],
        v16[12..v16.len() - CHECKSUM]
    );
    assert_eq!(
        u32::from_le_bytes(upgraded[8..12].try_into().unwrap()),
        VERSION
    );
    assert_eq!(upgrade_file(v16.clone(), crc32c), Ok(upgraded.clone()));
    let direct = Snapshot::from_bytes(v16.clone(), Machine::Aarch64, crc32c).unwrap();
    let via = Snapshot::from_bytes(upgraded, Machine::Aarch64, crc32c).unwrap();
    assert_eq!(direct, via, "reading version 16 is its upgrade");
    let h = via.handles();
    assert_eq!(h, two_sessions());
    assert!(
        h.sessions
            .iter()
            .all(|s| s.turns.is_empty() && s.answers.is_empty())
    );
    let t = via.tree();
    assert_eq!(t.spec.label.as_bytes(), b"agent.v16");
    assert!(!t.spec.modules.is_empty());
    let size = via.files().stat(None, b"/data/note").unwrap().size;
    assert_eq!(size, b"kept across versions".len() as u64);
    let v15 = include_bytes!("../tests/data/version-15.rhz").to_vec();
    let up = upgrade(v15, crc32c).unwrap();
    assert_eq!(u32::from_le_bytes(up[8..12].try_into().unwrap()), VERSION);
    let mut bad = v16;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}
