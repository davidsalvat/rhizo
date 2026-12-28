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
        1 => Just(Op::End),
    ]
}

type Cell = (Meter, BTreeSet<u64>);

fn others(cells: &[Cell], at: usize, block: u64) -> bool {
    (cells.iter().enumerate()).any(|(i, c)| i != at && c.1.contains(&block))
}

/// Room for a copy of a block others hold: from the pot, or counted.
fn room(meter: &Meter) -> Option<bool> {
    match meter.copy_file_block() {
        true => Some(true),
        false => meter.charge(FRAME_SIZE).then_some(false),
    }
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
                        prop_assert_eq!(cells[at].0.used(), LIMIT);
                    }
                }
                Op::Rewrite(n) => {
                    let Some(block) = pick(n).filter(|&b| others(&cells, at, b)) else {
                        continue;
                    };
                    prop_assert_eq!(room(&cells[at].0), Some(true), "never refused");
                    cells[at].1.remove(&block);
                    cells[at].1.insert(next);
                    next += 1;
                }
                Op::Fail(n) => {
                    if pick(n).is_some_and(|b| others(&cells, at, b)) {
                        prop_assert_eq!(room(&cells[at].0), Some(true));
                        cells[at].0.undo_file_copy();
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
                Op::End => {
                    let has = cells[at].1.clone();
                    let shared = has.iter().filter(|&&b| others(&cells, at, b)).count();
                    let mut cell = cells.swap_remove(at);
                    let files = cell.0.leave_files(shared as u64);
                    RESERVE.shift(cell.0.end() + files, 0);
                }
            }
            for (meter, has) in &cells {
                prop_assert_eq!(meter.used(), has.len() as u64);
            }
            let blocks: BTreeSet<u64> = cells.iter().flat_map(|c| c.1.clone()).collect();
            let limits = cells.len() as u64 * LIMIT;
            prop_assert_eq!(RESERVE.frames() - base + blocks.len() as u64, limits);
        }
        drop(cells);
        prop_assert_eq!(RESERVE.frames(), base, "nothing stays set aside");
    }
}
