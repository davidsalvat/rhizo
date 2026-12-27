//! Volumes that grow while cells use them (design D3 of `grow-volumes`).

use super::*;

const ROOM: Shape = Shape {
    blocks: 4000,
    files: 1000,
    ..SMALL
};
/// What [`SMALL`] grows to here: its log is longer too.
const LARGER: Shape = Shape {
    blocks: 100,
    files: 60,
    ..SMALL
};

/// The table of `disk`, durable before it is used, as a kernel reads it.
fn open(disk: &mut Disk) -> Table {
    let blocks = [0, 1, 2, 3].map(|at| disk.read(at));
    let (table, ops) = Table::open(blocks.each_ref(), BLOCKS, CRC)
        .unwrap()
        .expect("a store");
    disk.run(&ops, usize::MAX);
    table
}

/// A growth of the first volume of a table, under way.
struct Growing {
    entry: Entry,
    ops: Vec<Op>,
    /// Operations done, and whether the next one was sent.
    done: usize,
    sent: bool,
}

impl Growing {
    fn new(table: &Table, to: Shape) -> Self {
        let (next, ops) = table.grow(b"data", to.blocks, to.files, CRC).unwrap();
        assert_eq!(next.volumes[0].shape, to);
        Self {
            entry: next.volumes[0].clone(),
            ops,
            done: 0,
            sent: false,
        }
    }

    fn is_over(&self) -> bool {
        self.done == self.ops.len()
    }

    /// Sends the next operation or answers the one sent; after the last
    /// one the volume takes its new limits.
    fn step(&mut self, m: &mut Machine) {
        const TAG: u32 = u32::MAX; // no request of the volume has it
        if self.is_over() {
            return;
        }
        let op = &self.ops[self.done];
        self.sent = !self.sent;
        if self.sent {
            return m.disk.arrive(TAG, op);
        }
        match op {
            Op::Flush => m.disk.flush(),
            _ => m.disk.answer(TAG),
        }
        self.done += 1;
        if self.is_over() {
            self.apply(m);
        }
    }

    fn apply(&self, m: &Machine) {
        assert!(m.volume.grow(Growth::new(&self.entry).unwrap()));
    }
}

fn grow(m: &mut Machine, table: &Table, to: Shape) -> Entry {
    let mut g = Growing::new(table, to);
    while !g.is_over() {
        g.step(m);
    }
    g.entry
}

/// Spec `volumes`, "Full, then grown".
#[test]
fn a_full_volume_grows_and_takes_the_write_that_failed() {
    let (disk, table) = made_with_room(SMALL, ROOM);
    let mut m = Machine::new(disk, &table.volumes[0]);
    let fd = m.open("/v/f", CREATE).unwrap();
    let full = |shape: Shape, seed| pattern(seed, shape.blocks as usize * BLOCK);
    m.write(fd, 0, &full(SMALL, 1)).unwrap();
    let end = |shape: Shape| u64::from(shape.blocks) * BLOCK as u64;
    let mkdir = |i: u32| move |fs: &mut Fs| fs.mkdir(None, format!("/v/{i}").as_bytes());
    for i in 2..SMALL.files {
        m.call(mkdir(i)).unwrap();
    }
    assert_eq!(m.write(fd, end(SMALL), b"x"), Err(Error::NoSpace));
    assert_eq!(m.call(mkdir(SMALL.files)), Err(Error::NoSpace));
    let mut reader = Fs::new();
    reader.mount_live(b"/v", &m.volume, false).unwrap();
    let theirs = reader.open(None, b"/v/f", READ, 0).unwrap();

    // Until it is over the limits are the old ones; reads go on.
    let mut g = Growing::new(&table, LARGER);
    while !g.is_over() {
        assert_eq!(m.write(fd, end(SMALL), b"x"), Err(Error::NoSpace));
        g.step(&mut m);
        std::mem::swap(&mut m.fs, &mut reader);
        assert!(m.read(theirs) == full(SMALL, 1));
        std::mem::swap(&mut m.fs, &mut reader);
    }
    for i in SMALL.files..LARGER.files {
        m.call(mkdir(i)).unwrap();
    }
    assert_eq!(m.call(mkdir(LARGER.files)), Err(Error::NoSpace));
    // Overwritten when full, as its log changes: it never lacks a place.
    for seed in 2..12 {
        m.write(fd, 0, &full(LARGER, seed)).unwrap();
        m.sync();
    }
    assert_eq!(m.write(fd, end(LARGER), b"x"), Err(Error::NoSpace));
    assert!(m.read(fd) == full(LARGER, 11));

    m.disk.cut(|| false);
    let table = open(&mut m.disk);
    assert_eq!(table.volumes, [g.entry]);
    let dump = Machine::new(m.disk, &table.volumes[0]).dump();
    assert!(dump["/v/f"] == Some(full(LARGER, 11)));
    assert_eq!(dump.len(), LARGER.files as usize - 1);
}

/// Grown again and again between commits, a volume neither gives a place in
/// use to another block nor loses one that got free.
#[test]
fn a_volume_that_grows_often_keeps_its_places() {
    let (disk, mut table) = made_with_room(SMALL, ROOM);
    let mut m = Machine::new(disk, &table.volumes[0]);
    let cold = m.open("/v/cold", CREATE).unwrap();
    m.write(cold, 0, &pattern(1, 8 * BLOCK)).unwrap();
    m.sync();
    let hot = m.open("/v/hot", CREATE).unwrap();
    let mut data = Vec::new();
    for more in 1..60 {
        // Its places are free for the commit after the next one.
        m.call(|fs| fs.truncate(hot, 0)).unwrap();
        let to = Shape {
            blocks: SMALL.blocks + more,
            ..SMALL
        };
        grow(&mut m, &table, to);
        table = open(&mut m.disk);
        data = pattern(more as u8, (to.blocks as usize - 8) * BLOCK);
        m.write(hot, 0, &data).unwrap();
        m.sync();
    }
    m.disk.cut(|| false);
    let dump = Machine::new(m.disk, &table.volumes[0]).dump();
    assert!(dump["/v/cold"] == Some(pattern(1, 8 * BLOCK)));
    assert!(dump["/v/hot"] == Some(data));
}

/// Runs `steps` on a volume that begins to grow before step `begin`, with
/// so many turns of the growth after each step; once grown, a file reaches
/// past the old size. The power goes after `cut` turns and steps. Whether
/// they were all made, and whether the log in use then went past its old
/// end.
fn cut_a_growth(steps: &[(Step, usize)], begin: usize, cut: usize, keep: u64) -> (bool, bool) {
    let (disk, table) = made_with_room(SMALL, ROOM);
    let mut both = Both::new(Machine::new(disk, &table.volumes[0]), Vec::new());
    let mut growing = Growing::new(&table, LARGER);
    let (mut left, mut past) = (cut, false);
    'all: for (i, (step, turns)) in steps.iter().enumerate() {
        let turns = if i < begin { 0 } else { *turns };
        for _ in 0..turns {
            if left == 0 {
                break 'all;
            }
            left -= 1;
            growing.step(&mut both.m);
        }
        if left == 0 {
            break;
        }
        left -= 1;
        both.step(step);
        if growing.is_over() && !past {
            past = true;
            let a = both.m.open("/v/past", CREATE).unwrap();
            let b = both.memory.open(None, b"/v/past", CREATE, 2).unwrap();
            both.states.push(dump_memory(&mut both.memory));
            let at = (u64::from(SMALL.blocks) + 5) * BLOCK as u64;
            both.write((a, b), at, &pattern(3, 100));
            both.close((a, b));
        }
    }
    let from = both.acknowledged();
    let entry = &table.volumes[0];
    let old_end = [0, 1].map(|i| entry.start + ROOM.log_at(i) + SMALL.log());
    let longer = both.m.disk.kept.keys().any(|at| {
        let new = LARGER.log() - SMALL.log();
        old_end.iter().any(|&end| (end..end + new).contains(at))
    });
    assert!(growing.is_over() || !longer, "past the old limits too soon");

    let mut disk = both.m.disk;
    disk.cut(coin(keep));
    let found = open(&mut disk).volumes.remove(0);
    let grown = found.shape == LARGER;
    assert!(grown || found.shape == SMALL && !growing.is_over());
    let mut m = Machine::new(disk, &found);
    let dump = m.dump();
    assert!(both.states[from..].contains(&dump), "{:?}", dump.keys());
    // It goes on, with the limits it has.
    let fd = m.open("/v/more", CREATE).unwrap();
    let wrote = m.write(fd, u64::from(SMALL.blocks) * BLOCK as u64, b"x");
    assert_eq!(wrote.is_ok(), grown);
    m.sync();
    (left > 0, longer)
}

/// Spec `volumes`, "Power cut at every request of a growth": commits end
/// before it, begin before it and end during it, begin during it, and come
/// after it.
#[test]
fn a_cut_at_every_request_of_a_growth() {
    let write = |p, seed| (Step::Write(p, 0, 9000, seed), 0);
    let mut steps = vec![write(0, 1), (Step::Sync, 0)];
    steps.extend((0..9).map(|i| (Step::Answer(i), 0)));
    steps.extend([write(1, 2), (Step::Sync, 0)]);
    let begin = steps.len();
    // Answers of the volume's disk between the turns of the growth.
    steps.extend((0..6).map(|i| (Step::Answer(i), 1)));
    steps.extend([(Step::Write(2, 100, 6000, 4), 1), (Step::Sync, 1)]);
    steps.extend((0..12).map(|i| (Step::Answer(i), 1)));
    for i in 0..12 {
        steps.extend([write(i % 3, i as u8 + 5), (Step::Sync, 0)]);
        steps.extend([0, 1, 2, 3].map(|i| (Step::Answer(i), 0)));
    }
    let mut longer = false;
    for cut in 0.. {
        let mut all = true;
        for keep in 0..6 {
            let (over, log) = cut_a_growth(&steps, begin, cut, keep);
            (all, longer) = (all && over, longer || log);
        }
        if all {
            break;
        }
    }
    assert!(longer, "no log went past its old end");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// The same with any calls, at any moment.
    #[test]
    fn a_cut_anywhere_around_a_growth(
        steps in prop::collection::vec((any_step(), 0usize..4), 1..50),
        begin in 0usize..20,
        cut in 0usize..90,
        keep in any::<u64>(),
    ) {
        cut_a_growth(&steps, begin, cut, keep);
    }
}

/// A flush of the new table fails: the volume goes on within its old limits,
/// loses nothing whichever table the disk has, and can grow again.
#[test]
fn a_growth_whose_flush_failed_leaves_the_volume_as_it_was() {
    let (disk, table) = made_with_room(SMALL, ROOM);
    let past = u64::from(SMALL.blocks) * BLOCK as u64;
    let mut found = [0, 0];
    let ops = Growing::new(&table, LARGER).ops;
    for failed in (0..ops.len()).filter(|&i| matches!(ops[i], Op::Flush)) {
        for seed in 0..32 {
            let mut m = Machine::started(disk.clone(), &table.volumes[0]);
            m.disk.run(&ops[..failed], usize::MAX);
            m.disk.fail(coin(seed));
            let fd = m.open("/v/f", CREATE).unwrap();
            assert_eq!(m.write(fd, past, b"x"), Err(Error::NoSpace));
            m.write(fd, 0, b"kept").unwrap();
            m.sync();

            let mut cut = m.disk.clone();
            cut.cut(|| false);
            let entry = open(&mut cut).volumes.remove(0);
            let dump = Machine::new(cut, &entry).dump();
            assert_eq!(dump["/v/f"], Some(b"kept".to_vec()));

            // The next request reads the table again.
            let shown = open(&mut m.disk);
            let is_new = shown.volumes[0].shape == LARGER;
            found[usize::from(is_new)] += 1;
            assert_eq!(Growing::new(&shown, LARGER).ops.is_empty(), is_new);
            let again = Growing::new(&shown, LARGER);
            if is_new {
                again.apply(&m);
            } else {
                grow(&mut m, &shown, LARGER);
            }
            m.write(fd, past, b"x").unwrap();
            m.sync();
            m.disk.cut(|| false);
            let entry = open(&mut m.disk).volumes.remove(0);
            assert_eq!(entry, again.entry);
            let mut want = b"kept".to_vec();
            want.resize(past as usize, 0);
            want.push(b'x');
            assert!(Machine::new(m.disk, &entry).dump()["/v/f"] == Some(want));
        }
    }
    assert!(found[0] > 0 && found[1] > 0, "{found:?}");
}

/// What a volume gets as it grows held a removed one's logs and data: none
/// of it is ever read, nor counts in its log.
#[test]
fn what_a_volume_grows_into_reads_as_zeros() {
    let (disk, table) = made_with_room(ROOM, ROOM);
    let mut m = Machine::new(disk, &table.volumes[0]);
    let fd = m.open("/v/secret", CREATE).unwrap();
    let blocks = ROOM.blocks as usize;
    m.write(fd, 0, &vec![0xaa; blocks * BLOCK]).unwrap();
    for i in 0..60 {
        m.write(fd, 0, &[i; 10]).unwrap();
        m.sync();
    }
    // Another in its place, with its room.
    let (none, ops) = table.remove(b"data", CRC).unwrap();
    m.disk.run(&ops, usize::MAX);
    let (mut table, _) = none.create(b"data", [2; 16], ROOM, BLOCKS, CRC).unwrap();
    let (_, ops) = none.create(b"data", [2; 16], ROOM, BLOCKS, CRC).unwrap();
    m.disk.run(&ops, usize::MAX);
    table.generation += 1;
    table.volumes[0].shape = SMALL;
    m.disk.run(&table.write(CRC), usize::MAX);
    let start = table.volumes[0].start;
    let new_log = start + ROOM.log_at(1) + SMALL.log();
    let new_data = start + ROOM.data_at() + u64::from(SMALL.data());
    for at in [new_log, new_data] {
        assert_ne!(m.disk.read(at), [0; BLOCK], "nothing was there");
    }

    let mut m = Machine::new(m.disk, &table.volumes[0]);
    let entry = grow(&mut m, &table, ROOM);
    // A block written in part here and there, in places of every kind, and
    // holes between.
    let fd = m.open("/v/f", CREATE).unwrap();
    let mut want = vec![0; blocks * BLOCK];
    for block in (0..blocks).step_by(3) {
        let at = block * BLOCK + block % 4000;
        want[at..at + 5].copy_from_slice(b"mine!");
        m.write(fd, at as u64, b"mine!").unwrap();
    }
    m.call(|fs| fs.truncate(fd, want.len() as u64)).unwrap();
    assert!(m.read(fd) == want);
    m.sync();
    let used = m.disk.kept.iter().filter(|(at, _)| **at >= new_data);
    assert!(
        used.into_iter()
            .any(|(_, b)| b.windows(5).any(|w| w == b"mine!"))
    );
    m.disk.cut(|| false);
    let mut m = Machine::new(m.disk, &entry);
    let dump = m.dump();
    assert!(dump["/v/f"] == Some(want) && dump.len() == 1);
}

#[test]
fn a_growth_that_is_refused_changes_nothing() {
    let (disk, table) = made_with_room(SMALL, ROOM);
    let grow = |name: &[u8], blocks, files| table.grow(name, blocks, files, CRC).map(|_| ());
    let largest = Err(TableError::Largest(ROOM));
    let Shape { blocks, files, .. } = SMALL;
    assert_eq!(grow(b"other", blocks, files), Err(TableError::NotFound));
    assert_eq!(grow(b"data", blocks - 1, 1000), Err(TableError::Smaller));
    assert_eq!(grow(b"data", 4000, files - 1), Err(TableError::Smaller));
    assert_eq!(grow(b"data", 4001, files), largest);
    assert_eq!(grow(b"data", blocks, 1001), largest);
    assert_eq!(grow(b"data", u32::MAX, u32::MAX), largest);
    assert_eq!(grow(b"data", 4000, 1000), Ok(()));
    let (same, ops) = table.grow(b"data", blocks, files, CRC).unwrap();
    assert!(same == table && ops.is_empty(), "nothing is written");

    // Nor does a volume take what is not its own, or less than it has.
    let mut m = Machine::new(disk, &table.volumes[0]);
    let entry = &table.volumes[0];
    let with = |shape, id| Entry {
        shape,
        id,
        ..entry.clone()
    };
    let fewer = Shape { files: 1, ..LARGER };
    let cache = Shape {
        cache: CACHE_MIN + 1,
        ..LARGER
    };
    for wrong in [
        with(LARGER, [9; 16]),
        with(fewer, entry.id),
        with(cache, entry.id),
    ] {
        assert!(!m.volume.grow(Growth::new(&wrong).unwrap()));
    }
    let fd = m.open("/v/f", CREATE).unwrap();
    let past = u64::from(blocks) * BLOCK as u64;
    assert_eq!(m.write(fd, past, b"x"), Err(Error::NoSpace));
    m.write(fd, past - 1, b"x").unwrap();
}
