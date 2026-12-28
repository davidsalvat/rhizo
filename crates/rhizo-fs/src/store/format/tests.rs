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
/// Room for a volume of [`SHAPE`] to grow.
const ROOM: Shape = Shape {
    blocks: 4 * SHAPE.blocks,
    files: 2 * SHAPE.files,
    ..SHAPE
};
const ZERO: Block = [0; BLOCK];
const DISK: u64 = 1 << 20;

fn entry(name: &[u8], id: u8, start: u64) -> Entry {
    Entry {
        name: name.to_vec(),
        id: [id; 16],
        start,
        shape: SHAPE,
        room: SHAPE,
    }
}

/// A table of two volumes, `generation` 4.
fn table() -> Table {
    Table {
        generation: 4,
        store: [9; 16],
        volumes: vec![
            Entry {
                room: ROOM,
                ..entry(b"data", 1, TABLE as u64 + SHAPE.region())
            },
            entry(&[b'x'; VOLUME_NAME_MAX], 2, TABLE as u64),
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

/// The blocks of a store with the tables `a`, in slot 0, and `b`.
fn store(a: &Table, b: &Table) -> [Box<Block>; TABLE] {
    let ([a, x], [b, y]) = (a.encode(crc), b.encode(crc));
    [a, b, x, y]
}

fn read(blocks: &[Box<Block>; TABLE]) -> Result<Option<Table>> {
    Table::decode(blocks.each_ref().map(|b| &**b), DISK, crc)
}

/// Decodes `t`, of generation 4, from its slot.
fn decode(t: &Table) -> Result<Option<Table>> {
    read(&store(t, &before()))
}

#[test]
fn the_newer_table_counts() {
    assert_eq!(decode(&table()), Ok(Some(table())));
    let mut next = table();
    next.generation = 5;
    next.volumes.pop();
    let good = store(&table(), &next);
    assert_eq!(read(&good), Ok(Some(next.clone())));
    // A header damaged: the other could undo a change. So could the older
    // table if the entries of the newer are.
    for lost in [ZERO, [1; BLOCK]] {
        for (at, what) in [
            (0, "slot 0 of the volume table"),
            (1, "slot 1 of the volume table"),
            (3, "the entries in slot 1 of the volume table"),
        ] {
            let mut bad = good.clone();
            *bad[at] = lost;
            assert_eq!(read(&bad), Err(Refused::Corrupt(what)));
        }
        // The older entries are where the next table was being written.
        let mut cut = good.clone();
        *cut[2] = lost;
        assert_eq!(read(&cut), Ok(Some(next.clone())));
    }
    // Two slots that never followed each other, or in each other's place.
    let turn = Err(Refused::Corrupt("the generations of slots 0 and 1"));
    assert_eq!(read(&store(&next, &table())), turn);
    next.generation = 7;
    assert_eq!(read(&store(&table(), &next)), turn);
}

#[test]
fn the_first_table_is_alone() {
    let mut first = before();
    first.generation = 1;
    let [header, entries] = first.encode(crc);
    assert!(*entries == ZERO, "so a cut write of them is no store yet");
    let mut disk = [Box::new(ZERO), header, Box::new(ZERO), entries];
    assert_eq!(read(&disk), Ok(Some(first)));
    disk[0][0] = 1;
    assert!(read(&disk).is_err());
}

/// Every way a power loss can tear the write of `new` over `old` with one
/// boundary between sectors written and not, either side first.
fn torn(old: &Block, new: &Block) -> Vec<Box<Block>> {
    let mut out = Vec::new();
    for at in (0..=BLOCK).step_by(512) {
        let (mut first, mut last) = (Box::new(*old), Box::new(*old));
        first[..at].copy_from_slice(&new[..at]);
        last[at..].copy_from_slice(&new[at..]);
        out.extend([first, last]);
    }
    out
}

/// `count` volumes.
fn many(generation: u64, count: usize) -> Table {
    let volumes = (0..count as u64)
        .map(|i| {
            let name = format!("{i:0>63}");
            let start = TABLE as u64 + i * SHAPE.region();
            entry(name.as_bytes(), i as u8, start)
        })
        .collect();
    Table {
        generation,
        store: [9; 16],
        volumes,
    }
}

#[test]
fn a_table_torn_as_it_is_written_is_the_old_or_the_new_one() {
    // What the slot written over held: a table of as many, or of none.
    for (was, old, new) in [
        (many(3, 31), many(4, 31), many(5, 32)),
        (many(3, 31), many(4, 32), many(5, 31)),
        (many(3, 0), many(4, 32), many(5, 31)),
        (many(3, 32), many(4, 1), many(5, 0)),
    ] {
        let start = store(&old, &was);
        assert_eq!(read(&start), Ok(Some(old.clone())));
        let [header, entries] = new.encode(crc);
        for b in torn(&start[3], &entries) {
            let mut disk = start.clone();
            disk[3] = b;
            assert_eq!(read(&disk), Ok(Some(old.clone())), "entries cut");
        }
        for b in torn(&start[1], &header) {
            let mut disk = start.clone();
            (disk[1], disk[3]) = (b, entries.clone());
            let found = read(&disk).expect("a table").expect("a table");
            assert!(found == old || found == new);
        }
        let mut disk = start;
        (disk[1], disk[3]) = (header, entries);
        assert_eq!(read(&disk), Ok(Some(new)));
    }
}

#[test]
fn a_store_torn_as_it_is_made_is_new_or_unused() {
    let first = Table {
        generation: 1,
        ..before()
    };
    let [header, entries] = first.encode(crc);
    for b in torn(&ZERO, &header) {
        let disk = [Box::new(ZERO), b, Box::new(ZERO), entries.clone()];
        let found = read(&disk).expect("no damage");
        assert!(found.is_none() || found.as_ref() == Some(&first));
    }
    // Its first volume, over a slot that never held a table.
    let one = many(2, 1);
    let [next, volumes] = one.encode(crc);
    let start = [Box::new(ZERO), header, Box::new(ZERO), entries];
    for b in torn(&ZERO, &volumes) {
        let mut disk = start.clone();
        disk[2] = b;
        assert_eq!(read(&disk), Ok(Some(first.clone())));
    }
    for b in torn(&ZERO, &next) {
        let mut disk = start.clone();
        (disk[0], disk[2]) = (b, volumes.clone());
        let found = read(&disk).expect("a table").expect("a table");
        assert!(found == first || found == one);
    }
}

#[test]
fn a_header_torn_as_it_is_written_is_the_old_or_the_new_one() {
    let id = [3; 16];
    for new in 2..6 {
        let old = [new - 2, new - 1].map(|g| header(g, &id, crc));
        for b in torn(&old[0], &header(new, &id, crc)) {
            let slots = match new % 2 {
                0 => [&*b, &*old[1]],
                _ => [&*old[1], &*b],
            };
            let found = generation(slots, &id, crc).expect("no damage");
            assert!(found == new || found == new - 1);
        }
    }
}

#[test]
fn a_disk_of_something_else_is_no_store() {
    let zero = || [(); TABLE].map(|()| Box::new(ZERO));
    assert_eq!(read(&zero()), Ok(None), "never used");
    for block in 0..TABLE {
        let mut disk = zero();
        disk[block][1080] = 0x53;
        assert_eq!(read(&disk), Err(Refused::NotAStore));
    }
    let mut disk = zero();
    disk[0] = table().encode(crc)[0].clone();
    disk[0][12] = 2;
    seal(&mut disk[0], crc);
    assert_eq!(read(&disk), Err(Refused::Version));
    // A volume's header is no table.
    disk[0] = header(4, &[1; 16], crc);
    assert_eq!(read(&disk), Err(Refused::NotAStore));
}

#[test]
fn refusals_say_what_and_that_nothing_was_written() {
    let id = [3; 16];
    let [a, mut b] = [6, 7].map(|g| header(g, &id, crc));
    b[100] = 1;
    let refused = generation([&a, &b], &id, crc).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "damaged: header slot 1; nothing was written"
    );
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
    let room = "a volume's room";
    assert_eq!(
        forge(&|t| t.volumes[0].room.blocks = SHAPE.blocks - 1),
        room
    );
    assert_eq!(forge(&|t| t.volumes[0].room.files = SHAPE.files - 1), room);
    assert_eq!(forge(&|t| t.volumes[0].room.blocks = u32::MAX), room);
    assert_eq!(forge(&|t| t.volumes[0].room.files = FILES_MAX + 1), room);
    let region = "a volume's region";
    assert_eq!(forge(&|t| t.volumes[0].start = 3), region);
    assert_eq!(forge(&|t| t.volumes[0].start = u64::MAX), region);
    // Its size would fit there, or beside the other one: its room does not.
    let last = DISK - ROOM.region();
    assert_eq!(forge(&|t| t.volumes[0].start = last + 1), region);
    let place = "two volumes in one place";
    assert_eq!(forge(&|t| t.volumes[0].start -= 1), place);
    assert_eq!(forge(&|t| t.volumes[1].room = ROOM), place);
    let alike = "two volumes alike";
    assert_eq!(forge(&|t| t.volumes[0].id = [2; 16]), alike);
    let same = [b'x'; VOLUME_NAME_MAX];
    assert_eq!(forge(&|t| t.volumes[0].name = same.to_vec()), alike);

    // The last place there is.
    let mut t = table();
    t.volumes[0].start = last;
    assert_eq!(decode(&t), Ok(Some(t)));
    // Counts and lengths no encoder writes.
    let forged = |count: u8, len: u8| {
        let mut disk = store(&table(), &before());
        disk[2][0] = len;
        let sum = crc(&disk[2][..]).to_le_bytes();
        disk[0][40] = count;
        disk[0][44..48].copy_from_slice(&sum);
        seal(&mut disk[0], crc);
        read(&disk)
    };
    assert_eq!(forged(2, 4), Ok(Some(table())));
    let count = Err(Refused::Corrupt("the number of volumes"));
    assert_eq!(forged(33, 4), count);
    assert_eq!(forged(2, 64), Err(Refused::Corrupt(name)));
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

/// Applies `change` to `t`, stopping wherever it can: before it does
/// anything, and then after each part of it.
fn apply(t: &mut Tree, change: Change<'_>) -> Result<()> {
    let mut more = 0;
    while !t.apply(change, t.touched + more)? {
        more = 1;
    }
    Ok(())
}

/// Applies `changes` to an empty tree of `shape`, `parts` blocks at a time
/// (each number for one call, over and over; without any, it never stops),
/// with every map in one piece at the end; or why one was refused, and the tree by then.
fn in_parts(
    shape: Shape,
    changes: &[Change<'_>],
    parts: &[u64],
) -> (Tree, core::result::Result<(), Refused>) {
    let mut t = Tree::new(shape);
    // With no room at all it may stop, as when the call before used it.
    let first = |t: &Tree| {
        if parts.is_empty() {
            u64::MAX
        } else {
            t.touched
        }
    };
    let mut parts = parts.iter().cycle();
    let mut next = |t: &Tree| parts.next().map_or(u64::MAX, |n| t.touched + n);
    for &c in changes {
        let mut over = t.apply(c, first(&t));
        while over == Ok(false) {
            over = t.apply(c, next(&t));
        }
        if let Err(e) = over {
            return (t, Err(e));
        }
    }
    for ino in 0..t.nodes.len() {
        while !t.flatten(ino, next(&t)) {}
    }
    (t, Ok(()))
}

/// The map of file `ino` in one piece.
fn map(t: &Tree, ino: usize) -> Vec<u32> {
    let mut t = t.clone();
    while !t.flatten(ino, t.touched + 1) {}
    match t.nodes[ino].take().map(|n| n.body) {
        Some(Body::File { blocks, .. }) => blocks.flat,
        _ => Vec::new(),
    }
}

/// Applies `changes` to an empty tree.
fn tree(changes: &[Change<'_>]) -> Result<Tree> {
    let mut t = Tree::new(SHAPE);
    for &c in changes {
        apply(&mut t, c)?;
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
    let Body::File { size: bytes, .. } = &t.nodes[2].as_ref().unwrap().body else {
        panic!("a file");
    };
    assert_eq!(*bytes, 20 * BLOCK as u64);
    let places = [HOLE, HOLE, HOLE, 100, 101, 102, 103, 104];
    assert_eq!(map(&t, 2), places);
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

/// The holes before a block cost next to nothing until the map is put in
/// one piece.
#[test]
fn holes_are_not_gone_through() {
    const LARGE: u32 = 1 << 20;
    let mut t = Tree::new(Shape {
        blocks: LARGE,
        ..SHAPE
    });
    let far = [
        make(1, false),
        name(0, 1, b"f"),
        size(1, LARGE),
        held(1, LARGE - 1, 7, 1),
    ];
    for c in far {
        apply(&mut t, c).unwrap();
    }
    assert_eq!((t.span, used(&t)), (LARGE, 1));
    let touched = u64::from(LARGE) / 100;
    assert!(t.touched < touched, "{}", t.touched);
    let places = map(&t, 1);
    assert_eq!(
        places.iter().position(|&p| p != HOLE),
        Some(places.len() - 1)
    );
    assert_eq!((places.len(), places.last()), (LARGE as usize, Some(&7)));
}

/// Several parts of a map, and one that is not whole.
const LONG: Shape = Shape {
    blocks: 3 * PART as u32 + 5,
    ..SHAPE
};

/// A file as large as its volume gives the same tree wherever the attach
/// stops.
#[test]
fn a_full_volume_is_the_same_in_any_parts() {
    let all = LONG.blocks;
    let changes = [
        make(1, false),
        name(0, 1, b"f"),
        size(1, all),
        held(1, 0, 0, all / 2),
        held(1, all / 2, all / 2, all - all / 2),
        size(1, all / 2),
        size(1, all),
    ];
    let (whole, over) = in_parts(LONG, &changes[..5], &[]);
    assert_eq!((over, whole.span, used(&whole)), (Ok(()), all, all));
    for changes in [&changes[..5], &changes] {
        let whole = in_parts(LONG, changes, &[]);
        for part in 1..=u64::from(all) + 8 {
            assert!(in_parts(LONG, changes, &[part]) == whole, "{part}");
        }
    }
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
    let more = [size(2, most), held(2, 0, 50, most)];
    refused(&more, "more blocks held than the volume's");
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
            Body::File { blocks, .. } => blocks.memory(),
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
            if apply(&mut t, to_change(c)).is_err() {
                prop_assert!(memory(&t) as u64 <= SHAPE.tree_memory());
                t = before;
            }
            let _ = t.check();
            prop_assert!(memory(&t) as u64 <= SHAPE.tree_memory());
            let maps: Vec<_> = (0..t.nodes.len()).map(|i| map(&t, i)).collect();
            let span: usize = maps.iter().map(Vec::len).sum();
            let mut places = maps.concat();
            places.retain(|&p| p != HOLE);
            prop_assert_eq!(span, t.span as usize);
            prop_assert_eq!(places.len(), used(&t) as usize);
            places.sort_unstable();
            places.dedup();
            prop_assert_eq!(places.len(), used(&t) as usize, "a block in two files");
        }
    }

    /// Any changes to files of several parts, refused ones too, give the
    /// same wherever each stops.
    #[test]
    fn any_changes_are_the_same_in_any_parts(
        given in prop::collection::vec(
            (0u8..8, 1u32..3, 0..LONG.blocks + 9, 0..LONG.data() + 9, 0..LONG.blocks + 9),
            0..12,
        ),
        parts in prop::collection::vec(1u64..3000, 1..6),
    ) {
        let sums = vec![0; 4 * 2 * PART];
        let mut changes = vec![
            make(1, false), name(0, 1, b"a"), size(1, LONG.blocks),
            make(2, false), name(0, 2, b"b"), size(2, LONG.blocks),
        ];
        for &(kind, ino, first, at, count) in &given {
            changes.push(match kind {
                0 => size(ino, first),
                1 => Change::Unname { dir: 0, name: if ino == 1 { b"a" } else { b"b" } },
                2 => Change::Free { ino },
                3..5 => {
                    let sums = &sums[..4 * (count as usize).min(2 * PART)];
                    Change::Written { ino, first: first / 2, at, sums }
                }
                _ => held(ino, first / 2, at, count / 2),
            });
            // Most sizes then leave room for the next change.
            if kind == 0 {
                changes.push(size(ino, LONG.blocks));
            }
        }
        let whole = in_parts(LONG, &changes, &[]);
        prop_assert!(in_parts(LONG, &changes, &parts) == whole);
        prop_assert!(in_parts(LONG, &changes, &[1]) == whole);
    }

    /// Any bytes of a table, header or log changed, with their CRC forged:
    /// refused or read, never a panic.
    #[test]
    fn forged_blocks_never_panic(
        block in 0usize..13,
        edits in prop::collection::vec((4usize..BLOCK, any::<u8>()), 1..6),
        near in any::<bool>(),
    ) {
        let mut log = log();
        let mut store = store(&table(), &before());
        let mut slot = header(4, &[1; 16], crc);
        let b = match block {
            10 => &mut store[0],
            11 => &mut slot,
            12 => &mut store[2],
            i => &mut log[i],
        };
        for (at, byte) in edits {
            // Half the time among the first fields, where it matters most.
            b[if near { 4 + at % 120 } else { at }] = byte;
        }
        match block {
            // As the log combines it.
            0..10 => {
                let sum = crc(&b[4..]) ^ crc(&[1; 16]);
                b[..4].copy_from_slice(&sum.to_le_bytes());
            }
            12 => {
                let sum = crc(&b[..]).to_le_bytes();
                store[0][44..48].copy_from_slice(&sum);
                seal(&mut store[0], crc);
            }
            _ => seal(b, crc),
        }
        if let Ok(Some(t)) = read(&store) {
            prop_assert!(t.volumes.len() <= VOLUMES);
            for v in &t.volumes {
                prop_assert!(v.start >= TABLE as u64 && v.start + v.room.region() <= DISK);
                prop_assert!(v.room.blocks >= v.shape.blocks && v.room.files >= v.shape.files);
            }
        }
        let _ = generation([&slot, &header(5, &[1; 16], crc)], &[1; 16], crc);
        if let Ok(end) = scan(of(3), &log) {
            prop_assert!(end.last_at < end.blocks && end.blocks <= log.len() as u64);
        }
        let mut t = Tree::new(SHAPE);
        for b in &log {
            if let Some(f) = of(3).frame(b) {
                for c in changes(f.payload) {
                    let _ = c.and_then(|c| apply(&mut t, c));
                }
            }
        }
    }
}
