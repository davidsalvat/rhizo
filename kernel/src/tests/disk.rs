//! The disk (design D3 of `add-volumes`).

use super::*;
use crate::disk;
use crate::sync::Global;
use core::sync::atomic::{AtomicUsize, Ordering};
use rhizo_virtio::blk::{BLOCK, Done, Op, REQUEST_MAX, Refused, Tag};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[ktest_case!(disk_reads_what_it_wrote)];

/// What the disk answered: the tag, whether it did it, the blocks read.
type Answer = (Tag, bool, Vec<u8>);

static ANSWERS: Global<Vec<Answer>> = Global::new(Vec::new());
/// Blocks every request in flight reads: 0 for writes and flushes.
static READING: AtomicUsize = AtomicUsize::new(0);

fn answered(done: &Done<'_, DirectMap>, _: u64) {
    let blocks = if done.ok {
        READING.load(Ordering::Relaxed)
    } else {
        0
    };
    let mut data = alloc::vec![0; blocks * BLOCK];
    for (i, block) in data.as_chunks_mut::<BLOCK>().0.iter_mut().enumerate() {
        done.block(i, block);
    }
    ANSWERS.with(|a| a.push((done.tag, done.ok, data)));
}

/// Runs a sleeping cell until the disk answered `count` requests: the
/// host's run loop is what polls it.
fn answers(count: usize) -> Vec<Answer> {
    let mut host = Host::new();
    let cell = spawn(&mut host, "sleeper", &[b"10000"]);
    host.run(|_| ANSWERS.with(|a| a.len()) >= count);
    assert!(host.kill(cell), "answered while the cell sleeps");
    let answers = ANSWERS.with(core::mem::take);
    assert_eq!(answers.len(), count, "all answered");
    assert!(answers.iter().all(|a| a.1), "all done");
    answers
}

/// Runs of blocks written at once, over the whole disk, read back in
/// another order as they were written, after a flush.
fn disk_reads_what_it_wrote() {
    const RUN: usize = REQUEST_MAX;
    let blocks = disk::blocks().expect("xtask gives every test VM a disk");
    let places = [0, 1000, 17, blocks - RUN as u64];
    // Not what an earlier run may have left there.
    let seed = crate::cell::now_ns();
    let data: Vec<Vec<u8>> = (0..places.len())
        .map(|p| {
            (0..(RUN * BLOCK / 8) as u64)
                .flat_map(|i| (seed ^ (p as u64) << 32 ^ i).to_le_bytes())
                .collect()
        })
        .collect();

    READING.store(0, Ordering::Relaxed);
    for (&block, data) in places.iter().zip(&data) {
        let data: Vec<&[u8; BLOCK]> = data.as_chunks().0.iter().collect();
        disk::submit(Op::Write { block, data: &data }, answered, 0).expect("a write");
    }
    answers(places.len());
    disk::submit(Op::Flush, answered, 0).expect("a flush");
    answers(1);

    READING.store(RUN, Ordering::Relaxed);
    let mut asked = Vec::new();
    for (place, &block) in places.iter().enumerate().rev() {
        let read = Op::Read { block, blocks: RUN };
        asked.push((disk::submit(read, answered, 0).expect("a read"), place));
    }
    for (tag, _, read) in answers(places.len()) {
        let place = asked.iter().find(|a| a.0 == tag).expect("a tag asked").1;
        assert!(read == data[place], "blocks from {}", places[place]);
    }

    // The start as it was, for the store of volumes that goes there.
    READING.store(0, Ordering::Relaxed);
    let zeros = Op::Write {
        block: 0,
        data: &[&[0; BLOCK]; RUN],
    };
    disk::submit(zeros, answered, 0).expect("a write");
    answers(1);

    let past = Op::Read {
        block: blocks,
        blocks: 1,
    };
    assert_eq!(disk::submit(past, answered, 0), Err(Refused::Range));
}
