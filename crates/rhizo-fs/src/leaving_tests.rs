//! Tests of what a cell copies before it goes to another domain (module
//! `leaving`).

use super::leaving::LOOKS;
use super::*;
use proptest::prelude::*;

const RW: OpenFlags = OpenFlags {
    read: true,
    write: true,
    create: true,
    exclusive: false,
    truncate: false,
    append: false,
    directory: false,
    nofollow: false,
};

fn none() -> Templates<'static> {
    Templates::new(Vec::new(), &[])
}

fn encoded(fs: &Fs) -> Vec<u8> {
    let mut out = Vec::new();
    fs.encode(&mut out);
    out
}

fn write(fs: &mut Fs, path: &[u8], at: usize, byte: u8) {
    fs.own();
    fs.unasked(|fs| {
        let fd = fs.open(None, path, RW, 2).unwrap();
        let at = Some((at * BLOCK) as u64);
        assert_eq!(fs.write(fd, &[byte], at), Ok(1));
        assert_eq!(fs.close(fd), Ok(()));
    });
}

/// Copies all `fs` is to copy; how many records and blocks.
fn leave(fs: &mut Fs, templates: &mut Templates<'_>) -> (usize, usize) {
    fs.own();
    let said = fs.blocks_to_copy(templates);
    let (mut at, mut records, mut blocks) = (Leaving::default(), 0, 0);
    while let Some(next) = fs.next_shared(&mut at, templates) {
        match next {
            Next::Record => {
                assert_eq!(fs.unasked(|fs| fs.own_record(&at)), Ok(()));
                records += 1;
            }
            Next::Block(_) => {
                assert!(fs.own_block(&at));
                blocks += 1;
            }
            Next::More => {}
        }
    }
    let base = Fs::new();
    let (counted, cost) = (fs.own_bytes(), fs.held_cost(&base));
    assert_eq!(fs.inherit_held(&base), cost, "the bits");
    assert_eq!(fs.own_bytes(), counted + cost, "are of its tables");
    assert_eq!(said, blocks as u64, "what it said before");
    (records, blocks)
}

/// Blocks `a` and `b` both hold.
fn in_common(a: &Fs, b: &Fs) -> usize {
    let blocks = |fs: &Fs| -> Vec<_> {
        let pages =
            |(ino, size): (Ino, u64)| (0..size.div_ceil(BLOCK as u64)).map(move |i| (ino, i));
        fs.files()
            .flat_map(pages)
            .filter_map(|(ino, i)| Some(fs.page(ino, i).unwrap().key()?.0))
            .collect()
    };
    let of_b = blocks(b);
    blocks(a).iter().filter(|k| of_b.contains(k)).count()
}

proptest! {
    /// Whatever forks wrote before one leaves, it then holds the same files,
    /// none of them with another; and the others hold theirs.
    #[test]
    fn who_left_shares_nothing(ops in prop::collection::vec((0usize..4, 0u8..5, 0usize..6), 0..40)) {
        let mut cells = vec![Fs::new()];
        for (at, op, n) in ops {
            let at = at % cells.len();
            let path = [b'/', b'a' + n as u8 % 3];
            if op == 0 && cells.len() < 4 {
                cells.push(cells[at].clone());
                continue;
            }
            let fs = &mut cells[at];
            match op {
                1 => {
                    fs.own();
                    let _ = fs.unasked(|fs| fs.mkdir(None, &[b'/', b'p' + n as u8]));
                }
                2 => {
                    fs.own();
                    let made = fs.unasked(|fs| fs.pipe(true, false));
                    if let Ok((_, end)) = made {
                        prop_assert_eq!(fs.unasked(|fs| fs.write_pipe(end, &[n as u8; 9])), Ok(9));
                    }
                }
                _ => write(fs, &path, n, op),
            }
        }
        while let Some(mut fs) = cells.pop() {
            let before: Vec<_> = cells.iter().chain([&fs]).map(encoded).collect();
            leave(&mut fs, &mut none());
            let after: Vec<_> = cells.iter().chain([&fs]).map(encoded).collect();
            prop_assert_eq!(before, after);
            prop_assert!(cells.iter().all(|c| in_common(c, &fs) == 0));
            prop_assert_eq!(fs.blocks_shared(), 0);
            prop_assert!(!copies::is_held(&fs.tables));
            prop_assert!(!fs.inodes.iter().flatten().any(copies::is_held));
            prop_assert!(!fs.objects.iter().flatten().any(copies::is_held));
            prop_assert_eq!(fs.held_cost(&Fs::new()), 0, "and has no bits");
        }
    }
}

/// What a template holds is not copied: there, or ended with its files held;
/// what a cell wrote since is, and all of it if nothing is held.
#[test]
fn what_a_template_holds_stays_shared() {
    for (ended, held) in [(false, true), (true, true), (true, false)] {
        let mut template = Fs::new();
        for path in [b"/a", b"/b"] {
            template.write_file(path, &[1; 3 * BLOCK]).unwrap();
        }
        let mut cell = template.clone();
        write(&mut cell, b"/a", 1, 2);
        let mut fork = cell.clone();
        let (there, ended_files) = match (ended, held) {
            (false, _) => (Some(template), None),
            (true, true) => (None, Some(template.leave_shared().0)),
            (true, false) => (None, None),
        };
        let mut templates = Templates::new(there.iter().collect(), ended_files.as_slice());
        let (_, blocks) = leave(&mut fork, &mut templates);
        assert_eq!(
            blocks,
            if held { 1 } else { 6 },
            "ended {ended}, held {held}"
        );
        assert_eq!(in_common(&fork, &cell), if held { 5 } else { 0 });
        assert_eq!(encoded(&fork), encoded(&cell));
    }
}

/// The search gives its place back every so many blocks, however many
/// templates hold what it passes, and goes on from there with templates
/// looked up again, as after a part.
#[test]
fn the_search_stops_however_little_there_is_to_copy() {
    const BLOCKS: usize = 1000;
    let mut template = Fs::new();
    template.write_file(b"/a", &[1; BLOCKS * BLOCK]).unwrap();
    // Others of other files; more of them than one call looks at.
    let others: Vec<Fs> = (0..2 * LOOKS).map(|_| Fs::new()).collect();
    let mut cell = template.clone();
    write(&mut cell, b"/a", BLOCKS - 1, 2);
    let fork = cell.clone();
    cell.own();
    for more in [0, others.len()] {
        let mut cell = cell.clone();
        cell.own();
        let there = || (others[..more].iter()).chain([&template]).collect();
        let (mut at, mut calls, mut blocks) = (Leaving::default(), 0, 0);
        loop {
            let from = at;
            let mut templates = Templates::new(there(), &[]);
            let Some(next) = cell.next_shared(&mut at, &mut templates) else {
                break;
            };
            calls += 1;
            let passed = at.block().saturating_sub(from.block());
            assert!(passed <= LOOKS, "{passed} blocks at once");
            match next {
                Next::Record => assert_eq!(cell.unasked(|fs| fs.own_record(&at)), Ok(())),
                Next::Block(_) => {
                    assert!(cell.own_block(&at));
                    blocks += 1;
                }
                Next::More => assert_ne!(at, from, "it goes on"),
            }
        }
        assert_eq!(blocks, 1, "all but one are the template's");
        assert!(calls > BLOCKS / LOOKS, "{calls} calls");
        assert_eq!(in_common(&cell, &fork), BLOCKS - 1);
    }
}

/// Whoever counts for what the cell held learns that it left, and nothing of
/// it later; and it learns nothing more of them.
#[test]
fn who_left_and_who_stays_learn_nothing_more() {
    for source_leaves in [false, true] {
        let mut source = Fs::new();
        source.write_file(b"/a", &[1; BLOCK]).unwrap();
        let mut copy = source.clone();
        copy.own_lent(1000);
        assert_eq!((copy.lent_back(), copy.lent()), (0, 1000));
        let leaves = if source_leaves {
            &mut source
        } else {
            &mut copy
        };
        leave(leaves, &mut none());
        if source_leaves {
            assert_eq!((copy.lent_back(), copy.lent()), (1000, 0), "it left");
        } else {
            drop(source);
            assert_eq!((copy.lent_back(), copy.lent()), (0, 1000), "still counted");
        }
    }
}

/// What new cells start with is never given back, so a cell that shares
/// nothing else has no bits; one that shares a file with a template has.
#[test]
fn what_new_cells_start_with_gets_no_bits() {
    let mut base = Fs::new();
    base.write_file(b"/its", b"for good").unwrap();
    for shares in [false, true] {
        let mut template = base.clone();
        template.own();
        write(&mut template, b"/a", 0, 1);
        let mut cell = if shares { &template } else { &base }.clone();
        cell.own();
        let there = vec![&template, &base];
        let next = cell.next_shared(&mut Leaving::default(), &mut Templates::new(there, &[]));
        assert!(matches!(next, None | Some(Next::More)), "nothing to copy");
        assert_eq!(cell.held_cost(&base) > 0, shares);
        assert_eq!(cell.inherit_held(&base) > 0, shares);
    }
}
