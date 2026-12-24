//! Lists in parts (change `list-in-parts`).

use super::*;
use crate::part::{Names, PART_BYTES, PART_ENTRIES, Part, Progress, cell_row_max};

/// More than a row of [`cell`] holds on the heap.
const HEAP: usize = 1 << 10;

/// A cell whose label has `label` bytes and that holds `rules` rules.
fn cell(id: u32, label: usize, rules: usize) -> CellInfo {
    let rule = Rule {
        proto: Proto::Tcp,
        addr: [10, 0, 0, 1],
        prefix: 32,
        lo: 1,
        hi: 2,
        opens: false,
    };
    CellInfo {
        id,
        image: b"idle".to_vec(),
        state: State::Running,
        tree: Some(TreeInfo {
            parent: 1,
            root: 1,
            label: vec![b'l'; label],
            limits: Limits::NONE,
            egress: Egress::Rules(vec![rule; rules]),
            module: false,
            modules: None,
        }),
    }
}

/// The part of `table` from `from` on that a kernel whose next number is
/// `end` replies, through its frame.
fn part(table: &[CellInfo], from: u32, end: u32) -> (u32, u32, Vec<CellInfo>) {
    let mut part = Part::new(Some(from));
    for c in table.iter().filter(|c| c.id >= from) {
        if !part.offer(c.id, Some(HEAP), || c.clone()).unwrap() {
            break;
        }
    }
    let reply = Message::Done {
        ns: 1,
        body: part.body(end, 0),
    }
    .encode(3);
    let payload = reply.len() - HEADER_LEN;
    // Its time, its tags, how far it goes and its count, beside the rows.
    assert!(payload <= PART_BYTES + 32, "{payload} bytes in a part");
    match Message::decode(&frames(&reply)[0]).unwrap() {
        Message::Done {
            body: Body::Part {
                next, end, body, ..
            },
            ..
        } => match *body {
            Body::List(rows) => (next, end, rows),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    /// Whatever ends and starts between two parts, a listing ends, shows a
    /// cell once at most, and shows each that lived through it.
    #[test]
    fn a_listing_shows_every_cell_that_stays(
        mut sizes in proptest::collection::vec((0usize..64, 0usize..64), 1..900),
        ends in proptest::collection::vec(any::<u16>(), 0..200),
        starts in 1u32..400,
    ) {
        sizes.push((64, 64));
        let mut table: Vec<_> = (1..)
            .zip(&sizes)
            .map(|(id, (l, r))| cell(id, *l, *r))
            .collect();
        let before = table.clone();
        let mut end = sizes.len() as u32 + 1;
        let mut ends = ends.chunks(20);
        let mut progress = Progress::default();
        let mut rows = Vec::new();
        let mut gone = Vec::new();
        let first = end;
        for parts in 0.. {
            // Never more parts than cells there were at the first.
            prop_assert!(parts <= first, "an endless listing");
            let (next, last, part) = part(&table, progress.from, end);
            rows.extend(part.into_iter().map(|c| c.id));
            if !progress.more(next, last).unwrap() {
                break;
            }
            for i in ends.next().unwrap_or(&[]) {
                gone.push(table.remove(*i as usize % table.len()).id);
            }
            // More cells start than a part holds.
            table.extend((end..end + starts).map(|id| cell(id, 64, 64)));
            end += starts;
        }
        prop_assert!(rows.is_sorted_by(|a, b| a < b), "a cell shown twice");
        let stayed = before.iter().map(|c| c.id).filter(|id| !gone.contains(id));
        for id in stayed {
            prop_assert!(rows.binary_search(&id).is_ok(), "cell {id} is missing");
        }
    }
}

/// A part examines a bounded number of entries, and goes on though it shows
/// none of them.
#[test]
fn a_part_without_rows_goes_on() {
    let mut progress = Progress::default();
    let entries = 2 * PART_ENTRIES as u32 + 1;
    let mut seen = Vec::new();
    loop {
        let mut part = Part::new(Some(progress.from));
        let mut examined = 0;
        for id in progress.from.max(1)..=entries {
            let heap = (id == entries).then_some(HEAP);
            if !part.offer(id, heap, || cell(id, 1, 0)).unwrap() {
                break;
            }
            examined += 1;
        }
        let Body::Part {
            next, end, body, ..
        } = part.body(entries + 1, 0)
        else {
            panic!("a part")
        };
        let Body::List(rows) = *body else {
            panic!("a list")
        };
        seen.push((examined, rows.len()));
        if !progress.more(next, end).unwrap() {
            break;
        }
    }
    let most = PART_ENTRIES;
    assert_eq!(seen, [(most, 0), (most, 0), (1, 1)]);
}

/// A kernel that first enters module children sends no row and says to ask
/// from the start again; the listing then ends at the first end it says.
#[test]
fn a_part_may_only_enter_module_children() {
    let mut progress = Progress::default();
    for _ in 0..2 {
        assert_eq!(progress.more(0, u32::MAX), Ok(true));
        assert_eq!(progress.from, 0);
    }
    assert_eq!(progress.more(50, 100), Ok(true));
    assert_eq!(progress.more(99, 400), Ok(true), "cells started since");
    assert_eq!(
        progress.more(100, 400),
        Ok(false),
        "every one from before was seen"
    );
    // One that gets no further would never end.
    let mut stuck = Progress::default();
    assert_eq!(stuck.more(50, 100), Ok(true));
    assert_eq!(stuck.more(50, 100), Err(Error::Malformed));
    assert_eq!(stuck.more(0, 100), Err(Error::Malformed));
    let mut again = Progress::default();
    let starts = (0..1000).take_while(|_| again.more(0, u32::MAX) == Ok(true));
    assert_eq!(starts.count(), 2 * 262_144 / PART_ENTRIES);
}

/// The largest row there can be takes what the kernel checks against a
/// part's size.
#[test]
fn the_largest_row_has_the_size_checked() {
    let mut largest = cell(1, 64, 64);
    let allow = crate::cell::Allow {
        module: vec![b'm'; 64],
        version: vec![b'v'; 64],
        memory: 1,
        cpu_ns: 1,
        sockets: 1,
        flags: 0,
    };
    largest.image = vec![b'i'; 64];
    largest.state = State::Suspended { bytes: 1 };
    largest.tree.as_mut().unwrap().modules = Some(Box::new(crate::cell::Modules {
        children: 1,
        memory: 1,
        cpu_ns: 1,
        sockets: 1,
        host: true,
        entries: vec![allow; 64],
    }));
    let size = |rows| {
        let body = Body::List(rows);
        Message::Done { ns: 1, body }.encode(1).len()
    };
    let row = size(vec![largest.clone(), largest.clone()]) - size(vec![largest]);
    assert_eq!(row, cell_row_max(64, 64, 64));
}

/// Names are found whatever the order and however often they are named; a
/// cell the host does not know, and no cell, have the number 0.
#[test]
fn names_of_named_cells() {
    let mut names = Names::new([9, 4, 0, 9, 7].into_iter()).unwrap();
    for (cell, id) in [(4, 1), (5, 2), (0, 3), (9, 4)] {
        names.found(cell, id);
    }
    assert_eq!([4, 5, 0, 9, 7].map(|c| names.host(c)), [1, 0, 0, 4, 0]);
}

/// Parts are of a list only, in a scope or not, and never of one another.
#[test]
fn only_lists_come_in_parts() {
    let from = |request| Request::From {
        from: 7,
        request: Box::new(request),
    };
    let scoped = |request| Request::Scoped {
        root: 3,
        request: Box::new(request),
    };
    let read = |r: Request| Request::decode(&frames(&r.encode(1))[0]);
    for list in [Request::List, Request::Grants(4), Request::Approvals] {
        for ok in [from(list.clone()), scoped(from(list))] {
            assert_eq!(read(ok.clone()), Ok(ok.clone()));
            // Version 8, which brought them, is the one before.
            let mut previous = ok.encode(1);
            previous[2] = PREVIOUS;
            assert_eq!(ok.encode_as(PREVIOUS, 1), Ok(previous));
        }
    }
    for wrong in [
        from(Request::Kill(3)),
        from(Request::Modules),
        from(from(Request::List)),
        from(scoped(Request::List)),
    ] {
        assert_eq!(read(wrong.clone()), Err(Error::Malformed), "{wrong:?}");
    }
    let part = |body| Message::Done {
        ns: 1,
        body: Body::Part {
            next: 1,
            end: 2,
            left_out: 3,
            body: Box::new(body),
        },
    };
    let read = |m: Message| Message::decode(&frames(&m.encode(1))[0]);
    let list = part(Body::List(vec![cell(1, 2, 3)]));
    assert_eq!(read(list.clone()), Ok(list));
    for wrong in [Body::None, Body::Cells(vec![1])] {
        assert_eq!(read(part(wrong)), Err(Error::Malformed));
    }
    let Message::Done { body, .. } = part(Body::Grants(Vec::new())) else {
        unreachable!()
    };
    assert_eq!(read(part(body)), Err(Error::Malformed), "a part of a part");
}
