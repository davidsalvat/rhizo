//! The audit records and their ring (design D18 of `add-cell-hierarchy`).

use super::*;
use crate::audit::{DETAIL_MAX, Kind, RING_BYTES, Record, Ring};

/// Bytes a record takes in the ring.
fn held(r: &Record) -> usize {
    2 + 41 + r.detail.len()
}

fn all(ring: &mut Ring, now: u64) -> Vec<Record> {
    core::iter::from_fn(|| ring.take(now)).collect()
}

const S: u64 = 1_000_000_000;

#[test]
fn audit_records_are_messages_of_version_4_only() {
    let message = Message::Audit(Record {
        seq: 9,
        ns: 7,
        kind: Kind::Attested,
        cell: 3,
        domain: 1,
        count: 1,
        dropped: 2,
        detail: b"template 4".to_vec(),
    });
    let found = frames(&message.encode(0));
    assert_eq!(Message::decode(&found[0]), Ok(message.clone()));
    let old = host_frames(&message.encode_as(PREVIOUS, 0));
    assert_eq!(Message::decode(&old[0]), Ok(message.clone()));
    let older = host_frames(&message.encode_as(3, 0));
    assert_eq!(Message::decode(&older[0]), Err(Error::Version));
    let mut bad = message.encode(0);
    bad[HEADER_LEN + 16] = 99; // no such kind of record
    assert_eq!(Message::decode(&frames(&bad)[0]), Err(Error::Malformed));
    let mut short = message.encode(0);
    short.truncate(short.len() - 1);
    short[8] -= 1; // the length says so
    assert_eq!(Message::decode(&frames(&short)[0]), Err(Error::Malformed));
}

#[test]
fn audit_kinds_have_names_and_codes() {
    for kind in Kind::ALL {
        assert_eq!(Kind::parse(kind.as_str()), Some(kind));
        assert_eq!(Kind::from_code(kind as u8), Some(kind));
    }
    assert!(Kind::Egress.is_denial() && Kind::Publish.is_denial() && Kind::Auth.is_denial());
    assert_eq!(Kind::parse("auth-refused"), Some(Kind::Auth));
    assert!(!Kind::Attested.is_denial() && !Kind::Created.is_denial());
    for kind in [
        Kind::Asked,
        Kind::Approved,
        Kind::Refused,
        Kind::Delegated,
        Kind::ModuleLoaded,
        Kind::ModuleUnloaded,
    ] {
        assert!(!kind.is_denial(), "{kind:?} is no denial");
    }
    assert_eq!(Kind::parse("module-unloaded"), Some(Kind::ModuleUnloaded));
    assert_eq!(Kind::parse("nothing"), None);
}

#[test]
fn audit_records_leave_in_order_with_their_fields() {
    let mut ring = Ring::new();
    assert!(!ring.pending(0));
    assert_eq!(ring.take(0), None);
    ring.record(5, Kind::Created, 3, 1, b"run hello");
    ring.record(6, Kind::Tree, 4, 1, b"policy: widens");
    assert!(ring.pending(6));
    let got = all(&mut ring, 6);
    assert_eq!(
        got,
        [
            Record {
                seq: 1,
                ns: 5,
                kind: Kind::Created,
                cell: 3,
                domain: 1,
                count: 1,
                dropped: 0,
                detail: b"run hello".to_vec(),
            },
            Record {
                seq: 2,
                ns: 6,
                kind: Kind::Tree,
                cell: 4,
                domain: 1,
                count: 1,
                dropped: 0,
                detail: b"policy: widens".to_vec(),
            },
        ]
    );
    assert!(!ring.pending(6));
}

#[test]
fn a_long_audit_detail_is_cut() {
    let mut ring = Ring::new();
    ring.record(0, Kind::Moved, 1, 1, &[b'x'; 1000]);
    assert_eq!(ring.take(0).unwrap().detail, [b'x'; DETAIL_MAX]);
}

/// The host away while cells cause 100,000 records: recording returns at
/// once every time, the ring stays within its bound, and the first record
/// after the host is back says how many were dropped, which is also the
/// gap in sequence numbers (spec `control-plane`, host away).
#[test]
fn a_full_audit_ring_drops_and_counts() {
    let mut ring = Ring::new();
    for k in 0..100_000u32 {
        ring.record(u64::from(k), Kind::Created, k, k, b"run idle");
    }
    let kept = all(&mut ring, 100_000);
    let bytes: usize = kept.iter().map(held).sum();
    assert!(bytes <= RING_BYTES && bytes > RING_BYTES - 64, "{bytes}");
    assert!(kept.iter().all(|r| r.dropped == 0));
    assert!(kept.windows(2).all(|w| w[1].seq == w[0].seq + 1));
    assert_eq!(kept[0].seq, 1, "the oldest are kept, the newest dropped");
    ring.record(200_000, Kind::Limits, 1, 1, b"");
    let next = ring.take(200_000).unwrap();
    assert_eq!(next.dropped, 100_000 - kept.len() as u64);
    assert_eq!(next.seq, kept.last().unwrap().seq + next.dropped + 1);
    // Room again: the one after carries no drop.
    ring.record(200_001, Kind::Limits, 1, 1, b"");
    assert_eq!(ring.take(200_001).unwrap().dropped, 0);
}

/// The host's record says whether it was kept, whatever was dropped or put
/// in before it in the same step: a count of denials let in then takes the
/// drops before it, and the record after it may still find no room.
#[test]
fn a_record_says_whether_it_was_kept() {
    let mut ring = Ring::new();
    ring.record(0, Kind::Signaled, 1, 1, b"signal 1");
    ring.record(0, Kind::Signaled, 1, 1, b"signal 1");
    while ring.record(1, Kind::Saved, 1, 1, &[b'x'; DETAIL_MAX]) {}
    // What is left holds the count of the signals, and no save after it.
    assert!(
        !ring.record(S, Kind::Saved, 1, 1, &[b'x'; DETAIL_MAX]),
        "full"
    );
    let kept = all(&mut ring, S);
    let counted = kept
        .iter()
        .find(|r| r.kind == Kind::Signaled && r.dropped > 0);
    assert!(counted.is_some(), "the count went in with the drops before");
    assert!(ring.record(S, Kind::Saved, 1, 1, b"room"));
}

/// 10,000 egress denials of one cell in one second to 250 destinations: the
/// first four by name at once, then, once the second is over, the repeats
/// of each and the count of the others with the last of them (spec
/// `networking`, denial storm).
#[test]
fn audit_denials_fold_per_cell_and_second() {
    let mut ring = Ring::new();
    for k in 0..10_000u64 {
        let to = format!("tcp 10.0.0.{}:443", k % 250);
        ring.record(5 * S + k * 1000, Kind::Egress, 7, 2, to.as_bytes());
    }
    ring.record(5 * S + 1, Kind::Egress, 8, 2, b"tcp 1.1.1.1:53");
    let first = all(&mut ring, 5 * S + 900_000_000);
    let told: Vec<_> = first
        .iter()
        .map(|r| (r.cell, r.count, &r.detail[..]))
        .collect();
    assert_eq!(
        told,
        [
            (7, 1, &b"tcp 10.0.0.0:443"[..]),
            (7, 1, b"tcp 10.0.0.1:443"),
            (7, 1, b"tcp 10.0.0.2:443"),
            (7, 1, b"tcp 10.0.0.3:443"),
            (8, 1, b"tcp 1.1.1.1:53"),
        ],
        "at once"
    );
    assert!(
        !ring.pending(5 * S + 999_999_999),
        "nothing more that second"
    );
    assert!(ring.pending(6 * S));
    let later = all(&mut ring, 6 * S);
    assert_eq!(later.len(), 5, "cell 8 was denied once: nothing to add");
    assert!(later.iter().all(|r| (r.kind, r.cell) == (Kind::Egress, 7)));
    assert!(later[..4].iter().all(|r| r.count == 39), "{later:?}");
    assert_eq!(later[4].count, 10_000 - 4 * 40);
    assert_eq!(later[4].detail, b"tcp 10.0.0.249:443");
    // The next second starts again.
    ring.record(6 * S, Kind::Egress, 7, 2, b"tcp 9.9.9.9:443");
    assert_eq!(ring.take(6 * S).unwrap().count, 1);
}

/// A harmless denial does not hide the next one, nor do its repeats (spec
/// `networking`, a harmless attempt first).
#[test]
fn a_second_destination_is_named() {
    let mut ring = Ring::new();
    for to in [
        &b"tcp 192.0.2.1:80"[..],
        b"tcp 192.0.2.1:80",
        b"tcp 198.51.100.7:443",
    ] {
        ring.record(0, Kind::Egress, 7, 7, to);
    }
    let got: Vec<_> = all(&mut ring, 0).into_iter().map(|r| r.detail).collect();
    assert_eq!(got, [&b"tcp 192.0.2.1:80"[..], b"tcp 198.51.100.7:443"]);
}

/// Sixty cells that repeat a denial fold as one does: none takes a record
/// for each.
#[test]
fn many_cells_denied_at_once_fold() {
    let mut ring = Ring::new();
    for _ in 0..100 {
        for cell in 1..=60 {
            ring.record(0, Kind::Egress, cell, 1, b"tcp 192.0.2.1:80");
        }
    }
    assert_eq!(all(&mut ring, 0).len(), 60);
    let later = all(&mut ring, S);
    assert_eq!(later.len(), 60);
    assert!(later.iter().all(|r| r.count == 99));
}

/// What cells cause without end while the host is away, denials or not,
/// leaves room for the record of what the host does next, which says how
/// many were dropped (spec `control-plane`, cells flood the ring).
#[test]
fn cells_leave_room_for_the_hosts_records() {
    let mut ring = Ring::new();
    for k in 0..10_000u32 {
        ring.caused(0, Kind::Egress, k, 1, b"tcp 192.0.2.1:80");
        ring.caused(0, Kind::Asked, 7, 1, b"approval 1 by its parent: waits");
    }
    ring.record(0, Kind::Policy, 1, 1, b"egress none");
    let got = all(&mut ring, 0);
    let last = got.last().unwrap();
    assert_eq!(last.kind, Kind::Policy);
    assert_eq!(last.dropped, 20_000 - (got.len() as u64 - 1));
    let bytes: usize = got[..got.len() - 1].iter().map(held).sum();
    assert!(bytes <= RING_BYTES / 2, "{bytes}");
}

#[test]
fn audit_folds_keep_kinds_apart() {
    let mut ring = Ring::new();
    for _ in 0..3 {
        ring.record(0, Kind::Egress, 7, 7, b"e");
        ring.record(0, Kind::Tree, 7, 7, b"t");
    }
    let got = all(&mut ring, S);
    let count = |k| -> u32 { got.iter().filter(|r| r.kind == k).map(|r| r.count).sum() };
    assert_eq!((count(Kind::Egress), count(Kind::Tree)), (3, 3));
}

#[test]
fn administrative_audit_records_never_fold() {
    let mut ring = Ring::new();
    for _ in 0..5 {
        ring.record(1, Kind::Policy, 7, 7, b"egress none");
    }
    assert_eq!(all(&mut ring, 1).len(), 5);
}

/// A flood of the host's signals to one cell folds as denials do, by
/// signal and outcome: each different detail goes in at once, its
/// repeats are counted (design D9 of `add-signals`).
#[test]
fn host_signals_fold_by_detail() {
    let mut ring = Ring::new();
    for _ in 0..1000 {
        ring.record(S, Kind::Signaled, 7, 0, b"signal 15 to cell 3: sent");
    }
    ring.record(S, Kind::Signaled, 7, 0, b"signal 2 to cell 3: sent");
    ring.record(S, Kind::Signaled, 7, 0, b"signal 15 to cell 3: sent");
    let first = all(&mut ring, S);
    assert_eq!(first.len(), 2, "each detail once, at once: {first:?}");
    assert_eq!(first[1].detail, b"signal 2 to cell 3: sent");
    let later = all(&mut ring, 2 * S);
    assert_eq!(later.len(), 1, "{later:?}");
    assert_eq!(later[0].count, 1000);
    assert_eq!(later[0].detail, b"signal 15 to cell 3: sent");
}

fn kind() -> impl Strategy<Value = Kind> {
    proptest::sample::select(Kind::ALL.to_vec())
}

proptest! {
    #[test]
    fn audit_record_messages_round_trip(
        seq in any::<u64>(), ns in any::<u64>(), kind in kind(),
        ids in any::<[u32; 3]>(), dropped in any::<u64>(), detail in bytes(),
    ) {
        let message = Message::Audit(Record {
            seq, ns, kind, cell: ids[0], domain: ids[1], count: ids[2], dropped, detail,
        });
        prop_assert_eq!(Message::decode(&frames(&message.encode(0))[0]), Ok(message));
    }

    /// Any records and takes, many cells at once: sequence numbers rise,
    /// every gap is the next record's drop count, the ring never holds more
    /// than its bound, and while nothing is dropped the counts of each
    /// cell's records add up to what it was refused or did.
    #[test]
    fn audit_gaps_are_drop_counts_and_counts_add_up(
        steps in proptest::collection::vec(
            (kind(), 0u32..12, 0usize..300, 0u64..1_500_000_000, any::<[bool; 2]>()), 1..300),
    ) {
        let mut ring = Ring::new();
        let (mut now, mut last, mut dropped) = (0u64, 0u64, 0u64);
        let mut done = std::collections::HashMap::<(u8, u32), u64>::new();
        let mut seen = std::collections::HashMap::<(u8, u32), u64>::new();
        let mut drain = |ring: &mut Ring, now: u64, seen: &mut std::collections::HashMap<(u8, u32), u64>|
            -> Result<u64, TestCaseError> {
            let mut sum = 0;
            let mut dropped = 0;
            while let Some(r) = ring.take(now) {
                prop_assert_eq!(r.seq, last + r.dropped + 1);
                last = r.seq;
                dropped += r.dropped;
                sum += held(&r);
                *seen.entry((r.kind as u8, r.cell)).or_default() += u64::from(r.count);
            }
            prop_assert!(sum <= RING_BYTES);
            Ok(dropped)
        };
        for (kind, cell, len, dt, [take, host]) in steps {
            now += dt;
            let detail = vec![b'd'; len];
            match host {
                true => drop(ring.record(now, kind, cell, 0, &detail)),
                false => ring.caused(now, kind, cell, 0, &detail),
            }
            *done.entry((kind as u8, cell)).or_default() += 1;
            if take {
                dropped += drain(&mut ring, now, &mut seen)?;
            }
        }
        dropped += drain(&mut ring, now + 2 * S, &mut seen)?;
        if dropped == 0 {
            prop_assert_eq!(seen, done);
        }
    }
}
