//! Round trips, every refusal of design D11, and fuzzers that forge CRCs.

use super::*;
use proptest::prelude::*;

/// CRC-32C, bit by bit.
fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |mut c, &b| {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = c >> 1 ^ (0x82f6_3b78 & (c & 1).wrapping_neg());
        }
        c
    })
}

const SHAPE: Shape = Shape {
    blocks: 64,
    files: 16,
    cache: CACHE_MIN,
};
const ZERO: Block = [0; BLOCK];
const DISK: u64 = 1 << 20;

fn entry(name: &[u8], id: u8, start: u64) -> Entry {
    Entry {
        name: name.to_vec(),
        id: [id; 16],
        start,
        shape: SHAPE,
    }
}

/// A table of two volumes, `generation` 4.
fn table() -> Table {
    Table {
        generation: 4,
        store: [9; 16],
        volumes: vec![
            entry(b"data", 1, 2 + SHAPE.region()),
            entry(&[b'x'; VOLUME_NAME_MAX], 2, 2),
        ],
    }
}

/// The table before [`table`], which has no volumes.
fn before() -> Table {
    Table {
        generation: 3,
        store: [9; 16],
        volumes: vec![],
    }
}

/// Decodes `t`, of generation 4, from its slot.
fn decode(t: &Table) -> Result<Option<Table>> {
    Table::decode([&t.encode(crc), &before().encode(crc)], DISK, crc)
}

#[test]
fn the_newer_table_counts() {
    assert_eq!(decode(&table()), Ok(Some(table())));
    let mut next = table();
    next.generation = 5;
    next.volumes.pop();
    let (a, b) = (table().encode(crc), next.encode(crc));
    let read = |a: &Block, b: &Block| Table::decode([a, b], DISK, crc);
    assert_eq!(read(&a, &b), Ok(Some(next)));
    // Either one damaged: the other could undo a change.
    let slot = Err(Refused::Corrupt("a slot of the table"));
    for lost in [ZERO, [1; BLOCK]] {
        assert_eq!(read(&a, &lost), slot);
        assert_eq!(read(&lost, &b), slot);
    }
    // Two slots that never followed each other, or in each other's place.
    let turn = Err(Refused::Corrupt("a slot's generation"));
    next = table();
    next.generation = 7;
    assert_eq!(read(&a, &next.encode(crc)), turn);
    assert_eq!(read(&b, &a), turn);
}

#[test]
fn the_first_table_is_alone() {
    let mut first = before();
    first.generation = 1;
    let b = first.encode(crc);
    let read = |a: &Block| Table::decode([a, &b], DISK, crc);
    assert_eq!(read(&ZERO), Ok(Some(first)));
    assert!(read(&[1; BLOCK]).is_err());
}

#[test]
fn a_disk_of_something_else_is_no_store() {
    let read = |a: &Block, b: &Block| Table::decode([a, b], DISK, crc);
    assert_eq!(read(&ZERO, &ZERO), Ok(None), "never used");
    let mut other = ZERO;
    other[1080] = 0x53;
    assert_eq!(read(&other, &ZERO), Err(Refused::NotAStore));
    assert_eq!(read(&ZERO, &other), Err(Refused::NotAStore));
    let mut later = table().encode(crc);
    later[12] = 2;
    seal(&mut later, crc);
    assert_eq!(read(&later, &ZERO), Err(Refused::Version));
    // A header is no table.
    let header = header(4, &[1; 16], crc);
    assert_eq!(read(&header, &ZERO), Err(Refused::NotAStore));
}

#[test]
fn forged_tables_are_refused() {
    let forge = |change: &dyn Fn(&mut Table)| {
        let mut t = table();
        change(&mut t);
        match decode(&t) {
            Err(Refused::Corrupt(what)) => what,
            other => panic!("{other:?}"),
        }
    };
    let name = "a volume's name";
    assert_eq!(forge(&|t| t.volumes[0].name.clear()), name);
    for bad in [&b"a/b"[..], b"a b", b"\n", "\u{e9}".as_bytes()] {
        assert_eq!(forge(&|t| t.volumes[0].name = bad.to_vec()), name);
    }
    let size = "a volume's size";
    assert_eq!(forge(&|t| t.volumes[0].shape.blocks = 0), size);
    assert_eq!(forge(&|t| t.volumes[0].shape.blocks = u32::MAX), size);
    assert_eq!(forge(&|t| t.volumes[0].shape.files = 0), size);
    assert_eq!(forge(&|t| t.volumes[0].shape.files = FILES_MAX + 1), size);
    assert_eq!(forge(&|t| t.volumes[0].shape.cache = CACHE_MIN - 1), size);
    assert_eq!(forge(&|t| t.volumes[0].shape.cache = CACHE_MAX + 1), size);
    let region = "a volume's region";
    assert_eq!(forge(&|t| t.volumes[0].start = 1), region);
    assert_eq!(forge(&|t| t.volumes[0].start = u64::MAX), region);
    let last = DISK - SHAPE.region();
    assert_eq!(forge(&|t| t.volumes[0].start = last + 1), region);
    let place = "two volumes in one place";
    assert_eq!(forge(&|t| t.volumes[0].start -= 1), place);
    let alike = "two volumes alike";
    assert_eq!(forge(&|t| t.volumes[0].id = [2; 16]), alike);
    let same = [b'x'; VOLUME_NAME_MAX];
    assert_eq!(forge(&|t| t.volumes[0].name = same.to_vec()), alike);

    // The last place there is.
    let mut t = table();
    t.volumes[0].start = last;
    assert_eq!(decode(&t), Ok(Some(t)));
    // Counts and lengths no encoder writes.
    for (at, what) in [(40, "the number of volumes"), (ENTRIES_AT, name)] {
        let mut b = table().encode(crc);
        b[at] = 64;
        seal(&mut b, crc);
        let read = Table::decode([&b, &before().encode(crc)], DISK, crc);
        assert_eq!(read, Err(Refused::Corrupt(what)));
    }
}

#[test]
fn a_full_table_fits_its_block() {
    let volumes = (0..VOLUMES as u64)
        .map(|i| {
            let name = format!("{i:0>63}");
            entry(name.as_bytes(), i as u8, 2 + i * SHAPE.region())
        })
        .collect();
    let t = Table {
        generation: 4,
        store: [9; 16],
        volumes,
    };
    assert_eq!(decode(&t), Ok(Some(t)));
}

#[test]
fn headers_give_the_newer_generation() {
    let id = [3; 16];
    let (a, mut b) = (header(6, &id, crc), header(7, &id, crc));
    assert_eq!(generation([&a, &b], &id, crc), Ok(7));
    assert!(generation([&a, &b], &[4; 16], crc).is_err(), "another's");
    let old = header(4, &id, crc);
    assert!(generation([&old, &b], &id, crc).is_err(), "not in turn");
    b[100] = 1;
    assert!(generation([&a, &b], &id, crc).is_err(), "damaged");
}

#[test]
fn shapes_hold_their_parts_apart() {
    assert!(SHAPE.is_valid());
    let gib = Shape {
        blocks: 1 << 18,
        files: 8192,
        cache: 1024,
    };
    for s in [SHAPE, gib] {
        assert_eq!(s.log_at(0), 2);
        assert_eq!(s.log_at(1), 2 + s.log());
        assert_eq!(s.data_at(), 2 + 2 * s.log());
        assert_eq!(s.region(), s.data_at() + u64::from(s.blocks + s.cache));
    }
    // What the design says of 1 GiB: about 10 MiB of memory.
    assert_eq!(gib.memory() >> 20, 10);
}

/// The log of volume 1 at `generation`.
fn of(generation: u64) -> Log {
    Log::new(crc, &[1; 16], generation)
}

/// The blocks of one record.
fn record(log: Log, commit: u64, chain: &mut u32, changes: &[Change<'_>]) -> Vec<Box<Block>> {
    let mut out = Vec::new();
    let mut emit = |b: &Block| out.push(Box::new(*b));
    let mut w = Writer::new(log, commit, *chain);
    for &c in changes {
        w.push(c, &mut emit);
    }
    *chain = w.finish(&mut emit);
    out
}

fn scan(of: Log, log: &[Box<Block>]) -> Result<End> {
    let mut s = Scan::new(of);
    for b in log {
        s.feed(b)?;
    }
    s.finish()
}

#[test]
fn records_give_back_their_changes() {
    let sums: Vec<u8> = (0..3000u32).flat_map(u32::to_le_bytes).collect();
    let long = [b'n'; NAME_MAX];
    let mut given = vec![
        Change::Make {
            ino: 1,
            dir: true,
            made: 1 << 40,
        },
        Change::Free { ino: 2 },
        Change::Unname {
            dir: 0,
            name: b"old",
        },
        Change::Size {
            ino: 3,
            size: 1 << 33,
        },
        Change::Held {
            ino: 3,
            first: 1,
            at: 2,
            count: 5,
        },
    ];
    // Names enough to end blocks at many lengths.
    given.extend((0..60).map(|ino| Change::Name {
        dir: 1,
        ino,
        name: &long[..1 + ino as usize * 4],
    }));
    let mut all = given.clone();
    all.push(Change::Written {
        ino: 3,
        first: 10,
        at: 20,
        sums: &sums,
    });
    let mut chain = 0;
    let blocks = record(of(1), 5, &mut chain, &all);
    let mut read = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        let f = of(1).frame(b).expect("whole");
        assert_eq!((f.commit, f.index), (5, i as u32));
        assert_eq!(f.last, i + 1 == blocks.len());
        read.extend(changes(f.payload).map(|c| c.expect("a change")));
    }
    assert_eq!(read[..given.len()], given);
    // The run was split between blocks, its CRCs in order.
    let (mut next, mut got) = ((10, 20), Vec::new());
    for c in &read[given.len()..] {
        let Change::Written {
            ino: 3,
            first,
            at,
            sums,
        } = *c
        else {
            panic!("{c:?}");
        };
        assert_eq!((first, at), next);
        let n = sums.len() as u32 / 4;
        next = (first + n, at + n);
        got.extend_from_slice(sums);
    }
    assert_eq!(got, sums);
}

/// A log of generation 3: a first record of commit 7 and commits 8 to 10,
/// of 1, 2, 3 and 4 blocks, then room.
fn log() -> Vec<Box<Block>> {
    let sums = [5; 4 * 3500];
    let mut chain = 0;
    let mut out = Vec::new();
    for i in 0..4u64 {
        let run = Change::Written {
            ino: 1,
            first: 0,
            at: 0,
            sums: &sums[..4 * (10 + 1011 * i as usize)],
        };
        out.extend(record(of(3), 7 + i, &mut chain, &[run]));
    }
    assert_eq!(out.len(), 1 + 2 + 3 + 4);
    out.resize_with(14, || Box::new(ZERO));
    out
}

#[test]
fn a_log_ends_after_its_last_whole_record() {
    let end = scan(of(3), &log()).unwrap();
    assert_eq!((end.blocks, end.last_at, end.commit), (10, 6, 10));
    assert_eq!(end.dropped, None);
    // Another generation's log, and an empty one, have no first record.
    let first = Err(Refused::Corrupt("the log's first record"));
    assert_eq!(scan(of(5), &log()), first);
    assert_eq!(scan(of(3), &[]), first);
    assert_eq!(scan(Log::new(crc, &[2; 16], 3), &log()), first, "another's");
    // A log full to its last block.
    let whole = scan(of(3), &log()[..10]).unwrap();
    assert_eq!((whole.blocks, whole.dropped), (10, None));
}

#[test]
fn a_cut_last_commit_is_dropped_and_an_earlier_one_refused() {
    for lost in 0..1u32 << 4 {
        // Any of the last record's blocks missing.
        let mut l = log();
        for i in (0..4).filter(|i| lost & 1 << i != 0) {
            *l[6 + i] = ZERO;
        }
        let end = scan(of(3), &l).unwrap();
        let (commit, dropped) = match lost {
            0 => (10, None),
            0b1111 => (9, None), // nothing of it is left to see
            _ => (9, Some(10)),
        };
        assert_eq!((end.commit, end.dropped), (commit, dropped), "{lost:b}");
    }
    for i in 0..6 {
        let mut l = log();
        l[i][777] ^= 1;
        assert!(
            scan(of(3), &l).is_err(),
            "block {i} is not the last commit's"
        );
    }
}

#[test]
fn blocks_left_in_a_log_are_never_taken_for_its_own() {
    let make = |ino| Change::Make {
        ino,
        dir: false,
        made: 8,
    };
    let old = log();
    // Commit 10 was cut (its first block lost), and written again shorter
    // over it: what is left of the first try follows it.
    let mut chain = scan(of(3), &old[..6]).unwrap().chain;
    let mut l = old.clone();
    *l[6] = *record(of(3), 10, &mut chain, &[make(1)])[0];
    let end = scan(of(3), &l).unwrap();
    assert_eq!((end.blocks, end.commit, end.dropped), (7, 10, None));
    // The new first block with the old other three: not a whole record.
    let mut long = scan(of(3), &old[..6]).unwrap().chain;
    let sums = [6; 4 * 3050];
    let run = Change::Written {
        ino: 1,
        first: 0,
        at: 0,
        sums: &sums,
    };
    let mut l = old;
    *l[6] = *record(of(3), 10, &mut long, &[run])[0];
    let end = scan(of(3), &l).unwrap();
    assert_eq!((end.commit, end.dropped), (9, Some(10)));
}

#[test]
fn a_record_past_the_logs_end_is_dropped() {
    let end = scan(of(3), &log()[..8]).unwrap();
    assert_eq!((end.commit, end.dropped), (9, Some(10)));
}

/// Applies `changes` to an empty tree.
fn tree(changes: &[Change<'_>]) -> Result<Tree> {
    let mut t = Tree::new(SHAPE);
    for &c in changes {
        t.apply(c)?;
    }
    t.check()?;
    Ok(t)
}

fn make(ino: u32, dir: bool) -> Change<'static> {
    Change::Make { ino, dir, made: 1 }
}

fn name(dir: u32, ino: u32, name: &[u8]) -> Change<'_> {
    Change::Name { dir, ino, name }
}

fn held(ino: u32, first: u32, at: u32, count: u32) -> Change<'static> {
    Change::Held {
        ino,
        first,
        at,
        count,
    }
}

fn size(ino: u32, blocks: u32) -> Change<'static> {
    Change::Size {
        ino,
        size: u64::from(blocks) * BLOCK as u64,
    }
}

fn used(t: &Tree) -> u32 {
    t.used.iter().map(|w| w.count_ones()).sum()
}

#[test]
fn a_tree_follows_its_changes() {
    let mut all = vec![
        make(1, true),
        name(0, 1, b"dir"),
        make(2, false),
        name(1, 2, b"file"),
        size(2, 20),
        held(2, 3, 100, 5),
    ];
    let t = tree(&all).unwrap();
    let Body::File {
        size: bytes,
        blocks,
    } = &t.nodes[2].as_ref().unwrap().body
    else {
        panic!("a file");
    };
    assert_eq!(*bytes, 20 * BLOCK as u64);
    let map = [HOLE, HOLE, HOLE, 100, 101, 102, 103, 104];
    assert_eq!(blocks[..], map);
    assert_eq!((t.span, used(&t)), (8, 5));

    // Written again elsewhere, cut, renamed.
    all.extend([
        held(2, 4, 200, 1),
        size(2, 5),
        Change::Unname {
            dir: 1,
            name: b"file",
        },
        name(0, 2, b"moved"),
    ]);
    let t = tree(&all).unwrap();
    assert_eq!((t.span, used(&t)), (5, 2));
    assert!(t.used[1] & 1 << (100 - 64) != 0 && t.used[3] & 1 << (200 - 192) != 0);
    // Cut to its holes, it spans nothing.
    all.push(size(2, 3));
    assert_eq!(tree(&all).map(|t| (t.span, used(&t))), Ok((0, 0)));

    // Everything removed; the numbers are free again.
    all.extend([
        Change::Unname {
            dir: 0,
            name: b"moved",
        },
        Change::Free { ino: 2 },
        Change::Unname {
            dir: 0,
            name: b"dir",
        },
        Change::Free { ino: 1 },
        make(2, true),
        name(0, 2, b"moved"),
    ]);
    let t = tree(&all).unwrap();
    assert!(t.nodes[1].is_none());
    assert_eq!((t.span, used(&t)), (0, 0));
}

#[test]
fn forged_trees_are_refused() {
    let refused = |changes: &[Change<'_>], what| {
        // A directory 1, a file 2 of 40 blocks with 0 to 9 at 0 to 9.
        let mut all = vec![
            make(1, true),
            name(0, 1, b"d"),
            make(2, false),
            name(0, 2, b"f"),
            size(2, 40),
            held(2, 0, 0, 10),
        ];
        assert!(tree(&all).is_ok());
        all.extend(changes);
        assert_eq!(tree(&all).err(), Some(Refused::Corrupt(what)));
    };
    let unname = |dir, name| Change::Unname { dir, name };
    let number = "a node's number";
    refused(&[make(SHAPE.files, true)], number);
    refused(&[name(1, 3, b"x")], number);
    refused(&[name(3, 1, b"x")], number);
    refused(&[Change::Free { ino: 9 }], number);
    refused(&[make(2, true)], "a node made twice");
    refused(&[make(0, true)], "a node made twice");
    refused(&[Change::Free { ino: 2 }], "a named node freed");
    refused(&[Change::Free { ino: 0 }], "a named node freed");
    let long = [b'a'; NAME_MAX + 1];
    for bad in [&b""[..], b"a/b", b"a\0", b".", b"..", &long] {
        refused(&[make(3, true), name(0, 3, bad)], "a file's name");
    }
    refused(&[name(1, 2, b"x")], "a node named twice");
    refused(&[name(1, 0, b"x")], "a node named twice");
    refused(&[make(3, true), name(0, 3, b"d")], "a name used twice");
    refused(&[make(3, true), name(2, 3, b"x")], "a name in a file");
    refused(&[unname(0, b"x")], "a name removed");
    refused(&[make(3, true)], "a node outside the tree");
    refused(&[unname(0, b"d")], "a node outside the tree");
    // A directory below itself, apart from the root.
    refused(
        &[unname(0, b"d"), name(1, 1, b"d")],
        "a node outside the tree",
    );
    let full = [
        make(3, false),
        name(1, 3, b"x"),
        unname(0, b"d"),
        Change::Free { ino: 1 },
    ];
    refused(&full, "a full directory freed");
    let most = SHAPE.blocks;
    refused(&[size(2, most + 1)], "a file's size");
    refused(&[size(1, 1)], "a directory's blocks");
    refused(&[held(1, 0, 50, 1)], "a directory's blocks");
    let data = SHAPE.data();
    let place = "a block's place";
    refused(&[held(2, 0, data, 1)], place);
    refused(&[held(2, 0, data - 1, 2)], place);
    refused(&[held(2, 0, u32::MAX, 2)], place);
    refused(&[held(2, 0, 50, 0)], place);
    refused(&[held(2, 40, 50, 1)], "a block past the end");
    refused(&[held(2, u32::MAX, 50, 1)], "a block past the end");
    refused(&[held(2, 10, 9, 1)], "a block in two places");
    let more = [
        make(3, false),
        name(0, 3, b"x"),
        size(3, most),
        held(3, most - 10, 50, 1),
    ];
    refused(&more, "more blocks than the volume's");
}

/// Bytes of memory `t` takes, within a few words a node.
fn memory(t: &Tree) -> usize {
    let nodes = t.nodes.capacity() * size_of::<Option<Node>>();
    let bodies: usize = t
        .nodes
        .iter()
        .flatten()
        .map(|n| match &n.body {
            // A map's nodes are at least a third full.
            Body::Dir(e) => e.keys().map(|k| k.capacity() + 3 * 40).sum(),
            Body::File { blocks, .. } => blocks.capacity() * 4,
        })
        .sum();
    nodes + bodies + t.used.capacity() * 8
}

fn any_change() -> impl Strategy<Value = (u8, [u32; 4], Vec<u8>)> {
    let small = prop_oneof![9 => 0u32..20, 3 => 0u32..400, 1 => any::<u32>()];
    let fields = [small.clone(), small.clone(), small.clone(), small];
    let name = prop_oneof![
        8 => prop::collection::vec(b'a'..b'e', 1..3),
        1 => prop::collection::vec(any::<u8>(), 0..300),
    ];
    (1u8..8, fields, name)
}

fn to_change((tag, [a, b, c, d], name): &(u8, [u32; 4], Vec<u8>)) -> Change<'_> {
    let (ino, name) = (*a, &name[..name.len().min(255)]);
    match tag {
        1 => make(ino, b % 2 == 0),
        2 => Change::Free { ino },
        3 => Change::Name {
            dir: ino,
            ino: *b,
            name,
        },
        4 => Change::Unname { dir: ino, name },
        5 => size(ino, *b),
        6 => Change::Written {
            ino,
            first: *b,
            at: *c,
            sums: &name[..name.len() / 4 * 4],
        },
        _ => held(ino, *b, *c, *d),
    }
}

proptest! {
    /// Any changes, applied until one is refused: never a panic, never more
    /// memory than was set aside, and the counts are those of the maps.
    #[test]
    fn any_changes_stay_within_the_volume(
        given in prop::collection::vec(any_change(), 0..200)
    ) {
        let mut t = Tree::new(SHAPE);
        for c in &given {
            // A refused change ends an attach; going on after it here
            // reaches more states.
            let before = t.clone();
            if t.apply(to_change(c)).is_err() {
                prop_assert!(memory(&t) as u64 <= SHAPE.tree_memory());
                t = before;
            }
            let _ = t.check();
            prop_assert!(memory(&t) as u64 <= SHAPE.tree_memory());
            let maps = || t.nodes.iter().flatten().filter_map(|n| match &n.body {
                Body::File { blocks, .. } => Some(blocks),
                Body::Dir(_) => None,
            });
            let span: usize = maps().map(Vec::len).sum();
            let mut places: Vec<u32> = maps().flatten().copied().filter(|&p| p != HOLE).collect();
            prop_assert_eq!(span, t.span as usize);
            prop_assert_eq!(places.len(), used(&t) as usize);
            places.sort_unstable();
            places.dedup();
            prop_assert_eq!(places.len(), used(&t) as usize, "a block in two files");
        }
    }

    /// Any bytes of a table, header or log changed, with their CRC forged:
    /// refused or read, never a panic.
    #[test]
    fn forged_blocks_never_panic(
        block in 0usize..12,
        edits in prop::collection::vec((4usize..BLOCK, any::<u8>()), 1..6),
        near in any::<bool>(),
    ) {
        let mut log = log();
        let mut slots = [table().encode(crc), header(4, &[1; 16], crc)];
        let b = match block {
            10 | 11 => &mut slots[block - 10],
            i => &mut log[i],
        };
        for (at, byte) in edits {
            // Half the time among the first fields, where it matters most.
            b[if near { 4 + at % 120 } else { at }] = byte;
        }
        seal(b, crc);
        if block < 10 {
            // As the log combines it.
            let sum = crc(&b[4..]) ^ crc(&[1; 16]);
            b[..4].copy_from_slice(&sum.to_le_bytes());
        }
        if let Ok(Some(t)) = Table::decode([&slots[0], &before().encode(crc)], DISK, crc) {
            prop_assert!(t.volumes.len() <= VOLUMES);
            for v in &t.volumes {
                prop_assert!(v.start >= 2 && v.start + v.shape.region() <= DISK);
            }
        }
        let _ = generation([&slots[1], &header(5, &[1; 16], crc)], &[1; 16], crc);
        if let Ok(end) = scan(of(3), &log) {
            prop_assert!(end.last_at < end.blocks && end.blocks <= log.len() as u64);
        }
        let mut t = Tree::new(SHAPE);
        for b in &log {
            if let Some(f) = of(3).frame(b) {
                for c in changes(f.payload) {
                    let _ = c.and_then(|c| t.apply(c));
                }
            }
        }
    }
}
