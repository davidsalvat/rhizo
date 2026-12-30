//! File blocks shared by a family of forks (design D7 of
//! `count-inherited-memory`), against a model of who holds which block.

use super::tests::serial;
use super::*;
use proptest::prelude::*;
use std::collections::BTreeSet;
use std::vec::Vec;

const LIMIT: u64 = 24;

#[derive(Debug, Clone)]
enum Op {
    /// Writes a new block.
    Write,
    /// Writes over one it has.
    Rewrite(usize),
    /// Finds memory for a copy of one it shares, and does not make it.
    Fail(usize),
    Delete(usize),
    Fork,
    /// Copies all it shares and leaves the others.
    Leave,
    /// Ends, or is suspended: its files go.
    End,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => Just(Op::Write),
        4 => any::<usize>().prop_map(Op::Rewrite),
        1 => any::<usize>().prop_map(Op::Fail),
        3 => any::<usize>().prop_map(Op::Delete),
        2 => Just(Op::Fork),
        1 => Just(Op::Leave),
        1 => Just(Op::End),
    ]
}

type Cell = (Meter, BTreeSet<u64>);

fn others(cells: &[Cell], at: usize, block: u64) -> bool {
    (cells.iter().enumerate()).any(|(i, c)| i != at && c.1.contains(&block))
}

proptest! {
    /// Whatever cells with a limit write, share, delete and leave behind,
    /// each counts the blocks it holds, and what is set aside and what is
    /// taken are together the limits: no block is promised twice.
    #[test]
    fn a_shared_block_is_set_aside_once_for_each_other_holder(
        ops in proptest::collection::vec((any::<usize>(), op()), 1..120),
    ) {
        let _serial = serial();
        let base = RESERVE.frames();
        let first = Meter::family(LIMIT);
        let mut cells: Vec<Cell> = std::vec![(first, BTreeSet::new())];
        let mut next = 0;
        for (at, op) in ops {
            if cells.is_empty() {
                break;
            }
            let at = at % cells.len();
            let pick = |n: usize| {
                let has = &cells[at].1;
                has.iter().nth(n % has.len().max(1)).copied()
            };
            match op {
                Op::Write => {
                    if cells[at].0.charge(FRAME_SIZE) {
                        cells[at].1.insert(next);
                        next += 1;
                    } else {
                        assert_eq!(cells[at].0.used(), LIMIT);
                    }
                }
                Op::Rewrite(n) => {
                    let Some(block) = pick(n).filter(|&b| others(&cells, at, b)) else {
                        continue;
                    };
                    assert_eq!(cells[at].0.start_file_copy(), Ok(()), "never refused");
                    cells[at].0.end_file_copy(true);
                    cells[at].1.remove(&block);
                    cells[at].1.insert(next);
                    next += 1;
                }
                Op::Fail(n) => {
                    if pick(n).is_some_and(|b| others(&cells, at, b)) {
                        assert_eq!(cells[at].0.start_file_copy(), Ok(()));
                        cells[at].0.end_file_copy(false);
                    }
                }
                Op::Delete(n) => {
                    let Some(block) = pick(n) else { continue };
                    match others(&cells, at, block) {
                        true => cells[at].0.gave_up_files(1),
                        false => cells[at].0.credit(FRAME_SIZE),
                    }
                    cells[at].1.remove(&block);
                }
                Op::Fork if cells.len() < 5 => {
                    let has = cells[at].1.clone();
                    // Its root table is its source's only page.
                    cells[at].0.set_pages(1);
                    let (mut copy, more) = cells[at].0.fork().expect("a family");
                    let more = more + cells[at].0.fork_files(&mut copy, has.len() as u64);
                    cells[at].0.set_pages(0);
                    RESERVE.add(more + copy.move_limit(LIMIT));
                    cells.push((copy, has));
                }
                Op::Fork => {}
                Op::Leave => {
                    for block in cells[at].1.clone() {
                        if others(&cells, at, block) {
                            assert_eq!(cells[at].0.start_file_copy(), Ok(()), "never refused");
                            cells[at].0.end_file_copy(true);
                            cells[at].1.remove(&block);
                            cells[at].1.insert(next);
                            next += 1;
                        }
                    }
                    cells[at].0.part_files(0);
                    assert!(!cells[at].0.shares_files());
                }
                Op::End => {
                    let has = cells[at].1.clone();
                    let shared = has.iter().filter(|&&b| others(&cells, at, b)).count();
                    let mut cell = cells.swap_remove(at);
                    let files = cell.0.leave_files(shared as u64);
                    RESERVE.shift(cell.0.end() + files, 0);
                }
            }
            for (meter, has) in &cells {
                assert_eq!(meter.used(), has.len() as u64);
            }
            let blocks: BTreeSet<u64> = cells.iter().flat_map(|c| c.1.clone()).collect();
            let limits = cells.len() as u64 * LIMIT;
            assert_eq!(RESERVE.frames() - base + blocks.len() as u64, limits);
        }
        drop(cells);
        assert_eq!(RESERVE.frames(), base, "nothing stays set aside");
    }
}

/// Who leaves takes along what the pot has for what a template holds, and the
/// others take none of it.
#[test]
fn who_leaves_keeps_what_is_set_aside_for_a_template_s_blocks() {
    let _serial = serial();
    let base = RESERVE.frames();
    let mut source = Meter::family(LIMIT);
    assert!(source.charge(3 * FRAME_SIZE));
    source.set_pages(1);
    let (mut copy, more) = source.fork().expect("a family");
    let more = more + source.fork_files(&mut copy, 3);
    source.set_pages(0);
    RESERVE.add(more + copy.move_limit(LIMIT));
    let aside = RESERVE.frames();
    copy.part_files(2);
    assert_eq!(RESERVE.frames(), aside);
    assert_eq!(
        [1, 2].map(|_| source.start_file_copy()),
        [Ok(()), Err(true)]
    );
    source.end_file_copy(true);
    for left in [2, 1] {
        assert_eq!(copy.start_file_copy(), Ok(()), "{left} left");
        copy.end_file_copy(true);
    }
    assert_eq!(copy.start_file_copy(), Err(false));
    assert_eq!(RESERVE.frames(), aside - 3);
    for mut meter in [source, copy] {
        assert_eq!(meter.leave_files(0), 0);
        RESERVE.shift(meter.end(), 0);
    }
    assert_eq!(RESERVE.frames(), base);
}

/// Cells on two CPUs that write or delete the same blocks at once, at their
/// limits: none is refused, and in the end each counts what it holds and
/// nothing is left aside.
#[test]
fn two_at_once_take_a_shared_block_once() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;
    const BLOCKS: u64 = 16;
    let _serial = serial();
    let base = RESERVE.frames();
    // Writes, or deletes, each block of `cell`, as `rhizo-abi` does.
    let run = |cell: &mut (Meter, Vec<Arc<u8>>), delete: bool| {
        let (meter, blocks) = cell;
        for _ in 0..BLOCKS {
            let block = blocks.remove(0);
            if delete {
                match Arc::into_inner(block) {
                    None => meter.gave_up_files(1),
                    Some(_) => meter.credit(FRAME_SIZE),
                }
                continue;
            }
            let copies = loop {
                if Arc::strong_count(&block) == 1 {
                    break false;
                }
                match meter.start_file_copy() {
                    Ok(()) => break true,
                    Err(true) => std::hint::spin_loop(),
                    Err(false) => assert_eq!(Arc::strong_count(&block), 1, "refused"),
                }
            };
            if !copies {
                blocks.push(block);
                continue;
            }
            blocks.push(Arc::new(1));
            meter.end_file_copy(Arc::into_inner(block).is_none());
        }
    };
    for round in 0..1000 {
        let mut a = (Meter::family(BLOCKS), Vec::new());
        for _ in 0..BLOCKS {
            assert!(a.0.charge(FRAME_SIZE));
            a.1.push(Arc::new(0));
        }
        a.0.set_pages(1);
        let (mut copy, more) = a.0.fork().expect("a family");
        let more = more + a.0.fork_files(&mut copy, BLOCKS);
        a.0.set_pages(0);
        RESERVE.add(more + copy.move_limit(BLOCKS));
        let mut b = (copy, a.1.clone());
        let ready = AtomicU32::new(0);
        let start = || {
            ready.fetch_add(1, Ordering::SeqCst);
            while ready.load(Ordering::SeqCst) < 2 {
                std::hint::spin_loop();
            }
        };
        std::thread::scope(|s| {
            s.spawn(|| {
                start();
                run(&mut b, round % 2 == 0);
            });
            start();
            run(&mut a, round % 3 == 0);
        });
        let held = (a.1.len() + b.1.len()) as u64;
        assert_eq!(a.0.used() + b.0.used(), held, "round {round}");
        assert_eq!(RESERVE.frames() - base, 2 * BLOCKS - held, "round {round}");
        for mut cell in [a, b] {
            assert_eq!(cell.0.leave_files(0), 0);
            RESERVE.shift(cell.0.end(), 0);
        }
        assert_eq!(RESERVE.frames(), base);
    }
}
