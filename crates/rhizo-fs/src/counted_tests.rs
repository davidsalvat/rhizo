//! A copy of a cell counts the blocks it writes, against a plain model of
//! who counts what (change `count-written-blocks`).

use super::tests::RW;
use super::*;
use proptest::prelude::*;
use std::sync::Mutex;

const OLD: OpenFlags = OpenFlags {
    create: false,
    ..RW
};
const B: u64 = BLOCK as u64;
const FILES: usize = 3;
const BLOCKS: usize = 4;
const CELLS: usize = 5;

/// A block of a file as the model has it: its bytes, all alike in each
/// half, and whether the cell counts it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Has {
    halves: [u8; 2],
    counted: bool,
}

#[derive(Debug, Clone, Default)]
struct Model {
    /// Of each file with a name, its slots.
    files: [Option<Vec<Option<Has>>>; FILES],
    /// One removed with a descriptor open on it.
    open: Option<Vec<Option<Has>>>,
    /// Holes it does not count.
    gaps: u64,
}

impl Model {
    fn slots(&self) -> impl Iterator<Item = &Option<Has>> {
        self.files.iter().chain([&self.open]).flatten().flatten()
    }

    fn holes(&self) -> u64 {
        self.slots().filter(|s| s.is_none()).count() as u64
    }

    fn counted(&self) -> u64 {
        self.slots().flatten().filter(|b| b.counted).count() as u64
    }

    fn charged(&self) -> u64 {
        self.counted() * (B + SLOT_COST) + (self.holes() - self.gaps) * SLOT_COST
    }

    fn uncount(&mut self) {
        let files = self.files.iter_mut().chain([&mut self.open]);
        for b in files.flatten().flatten().flatten() {
            b.counted = false;
        }
        self.gaps = self.holes();
    }

    fn settle(&mut self) {
        self.gaps = self.gaps.min(self.holes());
    }
}

#[derive(Debug, Clone)]
enum Op {
    /// Block, first half or whole, and the byte.
    Write(usize, usize, bool, u8),
    Truncate(usize, u64),
    Unlink(usize),
    /// Removed while open; what was removed so before is closed.
    UnlinkOpen(usize),
    Rename(usize, usize),
    /// A copy: whether it counts what its source counts.
    Copy(bool),
    /// Suspended and resumed.
    Resume,
    End,
}

fn op() -> impl Strategy<Value = Op> {
    let size = (0..=2 * BLOCKS as u64).prop_map(|half| half * B / 2);
    prop_oneof![
        8 => (0..FILES, 0..BLOCKS, any::<bool>(), 1u8..).prop_map(|(f, b, w, x)| Op::Write(f, b, w, x)),
        3 => (0..FILES, size).prop_map(|(f, s)| Op::Truncate(f, s)),
        1 => (0..FILES).prop_map(Op::Unlink),
        1 => (0..FILES).prop_map(Op::UnlinkOpen),
        1 => (0..FILES, 0..FILES).prop_map(|(f, g)| Op::Rename(f, g)),
        3 => any::<bool>().prop_map(Op::Copy),
        1 => Just(Op::Resume),
        1 => Just(Op::End),
    ]
}

fn name(f: usize) -> [u8; 2] {
    [b'/', b'a' + f as u8]
}

fn open(t: &mut Tables, f: usize) -> Option<Fd> {
    t.open(None, &name(f), OLD, 2).ok()
}

struct Cell {
    fs: Fs,
    has: Model,
    held: Option<Fd>,
}

impl Cell {
    /// Runs `op`; what it may add at most is what the cell is asked for.
    fn run(&mut self, op: &Op) {
        if self.fs.is_shared() {
            self.fs.own();
        }
        let has = &mut self.has;
        let held = &mut self.held;
        self.fs.unasked(|t| match *op {
            Op::Write(f, b, whole, x) => {
                let fd = open(t, f).unwrap_or_else(|| t.open(None, &name(f), RW, 2).unwrap());
                let file = has.files[f].get_or_insert_default();
                let len = if whole { BLOCK } else { BLOCK / 2 };
                let (most, before) = (t.write_cost(fd, b as u64 * B).0, t.charged());
                assert_eq!(t.write(fd, &vec![x; len], Some(b as u64 * B)), Ok(len));
                assert_eq!(t.charged() - before, most, "what it said");
                t.close(fd).unwrap();
                if file.len() <= b {
                    file.resize(b + 1, None);
                }
                let mut halves = file[b].map_or([0; 2], |h| h.halves);
                halves[0] = x;
                if whole {
                    halves[1] = x;
                }
                file[b] = Some(Has {
                    halves,
                    counted: true,
                });
            }
            Op::Truncate(f, size) => {
                let Some(fd) = open(t, f) else { return };
                t.truncate(fd, size).unwrap();
                t.close(fd).unwrap();
                let file = has.files[f].as_mut().unwrap();
                file.truncate(size.div_ceil(B) as usize);
                if size % B != 0
                    && file.len() as u64 == size.div_ceil(B)
                    && let Some(Some(last)) = file.last_mut()
                    && last.halves[1] != 0
                {
                    last.halves[1] = 0;
                    last.counted = true;
                }
                while let Some(None) = file.last() {
                    file.pop();
                }
            }
            Op::Unlink(f) => {
                if has.files[f].take().is_some() {
                    t.unlink(None, &name(f), false).unwrap();
                }
            }
            Op::UnlinkOpen(f) => {
                if let Some(fd) = open(t, f) {
                    if let Some(old) = held.replace(fd) {
                        t.close(old).unwrap();
                    }
                    t.unlink(None, &name(f), false).unwrap();
                    has.open = has.files[f].take();
                }
            }
            Op::Rename(f, g) => {
                if f != g && has.files[f].is_some() {
                    t.rename(None, &name(f), None, &name(g)).unwrap();
                    has.files[g] = has.files[f].take();
                }
            }
            Op::Copy(_) | Op::Resume | Op::End => unreachable!(),
        });
        self.has.settle();
    }

    fn check(&self) {
        let (fs, has) = (&self.fs, &self.has);
        assert_eq!(fs.blocks(), has.counted());
        assert_eq!(fs.charged() - fs.names(), has.charged());
        let all = has.slots().flatten().count() as u64;
        let slots = (all + has.holes()) * SLOT_COST;
        assert_eq!(fs.holds() - fs.names(), all * B + slots);
        for (f, file) in has.files.iter().enumerate() {
            let Some(file) = file else { continue };
            let ino = fs.lookup(None, &name(f)).unwrap();
            let Node::File(f) = &fs.inode(ino).node else {
                panic!("a file");
            };
            let halves = |b: &Shared| [b[0], b[BLOCK - 1]];
            let blocks: Vec<_> = f.blocks.iter().map(|b| b.as_ref().map(halves)).collect();
            let model: Vec<_> = file.iter().map(|b| b.map(|b| b.halves)).collect();
            assert_eq!(blocks, model);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    /// Whatever cells and copies of them write, cut, remove and rename, in
    /// any order, each counts the blocks it wrote or its source counted when
    /// it says so, once each, and nothing at the end.
    #[test]
    fn a_copy_counts_what_it_writes(
        ops in prop::collection::vec((0..CELLS, op()), 1..60),
    ) {
        let mut cells = vec![Cell { fs: Fs::new(), has: Model::default(), held: None }];
        for (at, op) in ops {
            let at = at % cells.len();
            let n = cells.len();
            let cell = &mut cells[at];
            match op {
                Op::Copy(as_source) if n < CELLS => {
                    let (mut fs, mut has) = (cell.fs.clone(), cell.has.clone());
                    match as_source {
                        true if cell.fs.counts() => fs.count_as_source(),
                        _ => has.uncount(),
                    }
                    let held = cell.held;
                    cells.push(Cell { fs, has, held });
                }
                Op::Copy(_) => {}
                Op::Resume => {
                    let mut bytes = Vec::new();
                    cell.fs.encode(&mut bytes);
                    let uncounted = cell.fs.blocks_to_note().map(|most| {
                        let note = cell.fs.uncounted_data(most);
                        assert_eq!(note.bytes(), Uncounted::room(most));
                        note
                    });
                    cell.fs = Fs::decode(&bytes).unwrap();
                    if let Some(uncounted) = uncounted {
                        cell.fs.set_uncounted_data(&uncounted);
                    }
                }
                Op::End if n > 1 => {
                    let cell = cells.swap_remove(at);
                    let counted = cell.has.counted();
                    prop_assert!(cell.fs.leave() <= counted);
                }
                Op::End => {}
                op => cell.run(&op),
            }
            for cell in &cells {
                cell.check();
            }
        }
        for mut cell in cells {
            for f in 0..FILES {
                cell.run(&Op::Unlink(f));
            }
            if let Some(fd) = cell.held.take() {
                cell.fs.unasked(|t| t.close(fd)).unwrap();
            }
            prop_assert_eq!(cell.fs.charged(), 0);
        }
    }
}

/// The host tests' lock, as the kernel's.
struct Spin(Mutex<Tree>);

impl Lock for Spin {
    fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
        f(self.0.try_lock().expect("never locked twice").tables());
    }

    fn tree(&self, f: &mut dyn FnMut(&mut Tree)) -> bool {
        f(&mut self.0.try_lock().expect("never locked twice"));
        true
    }

    fn copy(&self) -> Option<Box<dyn Lock>> {
        let tree = self.0.try_lock().expect("never locked twice").copy();
        Some(Box::new(Self(Mutex::new(tree))))
    }
}

fn lock(tree: Tables) -> Box<dyn Lock> {
    Box::new(Spin(Mutex::new(Tree::new(tree))))
}

/// A cell of its own with `/d/f` and `/g`, two blocks each, and a copy of it
/// that wrote the first block of each.
fn source_and_copy() -> (Fs, Fs) {
    let mut source = Fs::new();
    for path in [&b"/d/f"[..], b"/g"] {
        source.put_file(path, &[1; 2 * BLOCK]).unwrap();
    }
    let mut copy = source.clone();
    copy.own();
    for path in [&b"/d/f"[..], b"/g"] {
        put(&mut copy, path, 0);
    }
    (source, copy)
}

/// Writes a byte in block `b` of the file at `path`.
fn put(fs: &mut Fs, path: &[u8], b: u64) -> usize {
    try_put(fs, path, b).unwrap()
}

fn try_put(fs: &mut Fs, path: &[u8], b: u64) -> Result<usize> {
    fs.unasked(|t| {
        let fd = t.open(None, path, OLD, 2)?;
        let done = t.write(fd, &[7], Some(b * B));
        t.close(fd)?;
        done
    })
}

/// A cell that shares a directory counts there what it counted before, and
/// a block another cell writes once: out of the room of the view, a new
/// block or one the owner had not counted alike.
#[test]
fn a_shared_directory_counts_what_is_written() {
    let (source, mut owner) = source_and_copy();
    let (before, holds) = (owner.charged(), owner.holds());
    assert_eq!(owner.blocks(), 2);
    let volume = owner.unasked(|t| t.share(b"/d", lock)).unwrap();
    assert_eq!((owner.charged(), owner.holds()), (before, holds));
    assert_eq!(owner.blocks(), 1, "without its volume's");
    let mut receiver = Fs::new();
    receiver.mount_live(b"/v", &volume, true).unwrap();
    volume.set_limit(volume.charged());
    assert_eq!(put(&mut receiver, b"/v/f", 0), 1, "counted");
    assert_eq!(try_put(&mut receiver, b"/v/f", 1), Err(Error::NoSpace));
    assert_eq!(owner.charged(), before);
    volume.set_limit(volume.charged() + BLOCK_COST);
    for _ in 0..2 {
        assert_eq!(put(&mut receiver, b"/v/f", 1), 1);
        assert_eq!(owner.charged(), before + BLOCK_COST);
    }
    assert_eq!(owner.holds(), holds, "it had the block");
    assert_eq!(source.charged(), source.holds(), "which its source counts");
}

/// The volume a copy has for itself of one its source shares counts what the
/// copy writes there, also through a copy of that copy.
#[test]
fn a_copy_of_a_volume_counts_what_it_writes() {
    let mut source = Fs::new();
    source.put_file(b"/d/f", &[1; 2 * BLOCK]).unwrap();
    source.share(b"/d", lock).unwrap();
    let counted = source.charged();
    let mut copy = source.clone();
    let names = counted - 2 * BLOCK_COST;
    copy.unasked(|_| ());
    copy.leave_views();
    for as_source in [false, true] {
        assert_eq!(copy.charged(), names, "as its source: {as_source}");
        copy.own();
        assert_eq!(copy.charged(), names);
        put(&mut copy, b"/d/f", 0);
        assert_eq!(copy.charged(), names + BLOCK_COST);
        put(&mut copy, b"/d/f", 0);
        assert_eq!(copy.charged(), names + BLOCK_COST);
        let mut next = copy.clone();
        next.count_as_source();
        copy = next;
    }
    assert_eq!(source.charged(), counted);
}

/// A cell that leaves its domain counts the blocks it copies for that, each
/// once, and not those a template holds.
#[test]
fn who_leaves_counts_what_it_copies() {
    let (source, mut copy) = source_and_copy();
    let mut fork = copy.clone();
    fork.count_as_source();
    fork.own();
    let before = (copy.blocks(), fork.blocks());
    assert_eq!(before, (2, 2));
    let mut templates = Templates::new(Vec::new(), &[]);
    let (mut at, mut new) = (Leaving::default(), 0);
    while let Some(next) = fork.next_shared(&mut at, &mut templates) {
        fork.unasked(|t| match next {
            Next::Record => t.own_record(&at).unwrap(),
            Next::Block(counted) => {
                assert!(t.own_block(&at));
                new += u64::from(!counted);
            }
            Next::More => {}
        });
    }
    assert_eq!((new, fork.blocks()), (2, 4));
    assert_eq!((copy.blocks(), source.blocks()), (2, 4));

    let mut templates = Templates::new(vec![&source], &[]);
    let mut at = Leaving::default();
    while let Some(next) = copy.next_shared(&mut at, &mut templates) {
        assert!(
            matches!(next, Next::Record | Next::More),
            "a block of its own"
        );
        if next == Next::Record {
            copy.unasked(|t| t.own_record(&at)).unwrap();
        }
    }
    assert_eq!(copy.blocks(), 2, "the template's stay so");
}
