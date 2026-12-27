//! Host tests against a simulated disk that reads the rings and serves
//! requests as a VMM does, over virtio-mmio and virtio-pci.

use super::*;
use crate::{DESC_F_NEXT, F_VERSION_1, MAGIC, reg};
use proptest::prelude::*;
use rhizo_hal::testing::FakePhysicalMemory;
use std::cell::RefCell;
use std::rc::Rc;

const RUN: u64 = 0x10_0000;
/// Blocks of the simulated disk.
const DISK: usize = 64;

#[derive(Debug)]
struct Disk {
    mem: FakePhysicalMemory,
    data: Vec<u8>,
    sectors: u64,
    /// The capacity grows at every read of its low half.
    growing: bool,
    features: [u32; 2],
    driver: [u32; 2],
    features_sel: usize,
    driver_sel: usize,
    status: u32,
    /// Ignores its reset.
    stuck: bool,
    queue_max: u32,
    num: u32,
    ready: u32,
    /// Descriptors, available ring, used ring.
    rings: [u64; 3],
    next: u16,
    /// Chains taken and not answered yet.
    taken: Vec<u16>,
    /// Requests served: type and first sector.
    served: Vec<(u32, u64)>,
    /// Answers requests as soon as it is told of them.
    prompt: bool,
    /// The status of every answer.
    answer: u8,
    /// Bytes missing at the end of every read.
    short: u32,
}

impl Disk {
    fn new() -> Self {
        Self {
            mem: FakePhysicalMemory::new(),
            data: vec![0; DISK * BLOCK],
            sectors: DISK as u64 * SECTORS,
            growing: false,
            features: [F_FLUSH, F_VERSION_1],
            driver: [0; 2],
            features_sel: 0,
            driver_sel: 0,
            status: 0,
            stuck: false,
            queue_max: 256,
            num: 0,
            ready: 0,
            rings: [0; 3],
            next: 0,
            taken: Vec::new(),
            served: Vec::new(),
            prompt: true,
            answer: S_OK,
            short: 0,
        }
    }

    fn read<const N: usize>(&self, at: u64) -> [u8; N] {
        let mut b = [0; N];
        self.mem.read_bytes(at, &mut b);
        b
    }

    fn notify(&mut self) {
        let [_, avail, _] = self.rings;
        while u16::from_le_bytes(self.read(avail + 2)) != self.next {
            let slot = avail + 4 + u64::from(self.next % self.num as u16) * 2;
            self.taken.push(u16::from_le_bytes(self.read(slot)));
            self.next = self.next.wrapping_add(1);
        }
        while self.prompt && !self.taken.is_empty() {
            self.serve(0);
        }
    }

    /// The chain from `head`: addresses, lengths and flags.
    fn chain(&self, head: u16) -> Vec<(u64, u32, u16)> {
        let mut out = Vec::new();
        let mut id = head;
        loop {
            let d: [u8; 16] = self.read(self.rings[0] + u64::from(id) * 16);
            let flags = u16::from_le_bytes([d[12], d[13]]);
            out.push((
                u64::from_le_bytes(d[..8].try_into().unwrap()),
                u32::from_le_bytes(d[8..12].try_into().unwrap()),
                flags & !DESC_F_NEXT,
            ));
            if flags & DESC_F_NEXT == 0 {
                return out;
            }
            id = u16::from_le_bytes([d[14], d[15]]);
        }
    }

    /// Serves the `i`th chain taken and gives it back.
    fn serve(&mut self, i: usize) {
        let head = self.taken.remove(i);
        let chain = self.chain(head);
        let (header, status) = (chain[0], chain[chain.len() - 1]);
        assert_eq!((header.1, header.2), (16, 0));
        assert_eq!((status.1, status.2), (1, DESC_F_WRITE));
        let h: [u8; 16] = self.read(header.0);
        let kind = u32::from_le_bytes(h[..4].try_into().unwrap());
        let sector = u64::from_le_bytes(h[8..].try_into().unwrap());
        let mut written = 1;
        if self.answer == S_OK {
            let mut at = sector as usize * 512;
            for &(addr, len, flags) in &chain[1..chain.len() - 1] {
                let range = at..at + len as usize;
                match kind {
                    T_IN => {
                        assert_eq!(flags, DESC_F_WRITE);
                        let len = len - self.short;
                        let data = &self.data[range][..len as usize];
                        self.mem.write_bytes(addr, data);
                        written += len;
                    }
                    T_OUT => {
                        assert_eq!(flags, 0);
                        self.mem.read_bytes(addr, &mut self.data[range]);
                    }
                    _ => panic!("data in a request of type {kind}"),
                }
                at += len as usize;
            }
        }
        self.served.push((kind, sector));
        self.mem.write_bytes(status.0, &[self.answer]);
        self.give_back(head.into(), written);
    }

    /// Puts `id` and `len` in the used ring.
    fn give_back(&mut self, id: u32, len: u32) {
        let used = self.rings[2];
        let idx = u16::from_le_bytes(self.read(used + 2));
        let slot = used + 4 + u64::from(idx % self.num as u16) * 8;
        self.mem.write_bytes(slot, &id.to_le_bytes());
        self.mem.write_bytes(slot + 4, &len.to_le_bytes());
        self.mem
            .write_bytes(used + 2, &idx.wrapping_add(1).to_le_bytes());
    }

    fn set_status(&mut self, value: u32) {
        if !(self.stuck && value == 0) {
            self.status = value;
        }
    }

    fn config(&mut self, offset: usize) -> u32 {
        match offset {
            0 => {
                let low = self.sectors as u32;
                if self.growing {
                    self.sectors += 1 << 32;
                }
                low
            }
            4 => (self.sectors >> 32) as u32,
            _ => 0,
        }
    }

    /// Writes 32-bit half `half` of ring address `ring`.
    fn set_ring(&mut self, ring: usize, half: usize, value: u32) {
        let shift = 32 * half;
        let kept = self.rings[ring] & !(0xffff_ffff << shift);
        self.rings[ring] = kept | u64::from(value) << shift;
    }
}

/// The disk's registers: virtio-mmio, or one of the virtio-pci structures.
#[derive(Debug, Clone)]
enum Regs {
    Mmio(Rc<RefCell<Disk>>),
    Common(Rc<RefCell<Disk>>),
    Notify(Rc<RefCell<Disk>>),
    Config(Rc<RefCell<Disk>>),
}

impl DeviceRegisters for Regs {
    fn read32(&mut self, offset: usize) -> u32 {
        match self {
            Self::Mmio(d) => {
                let mut d = d.borrow_mut();
                match offset {
                    reg::MAGIC => MAGIC,
                    reg::VERSION => 2,
                    reg::DEVICE_ID => BLOCK_DEVICE,
                    reg::DEVICE_FEATURES => d.features[d.features_sel],
                    reg::QUEUE_NUM_MAX => d.queue_max,
                    reg::QUEUE_READY => d.ready,
                    reg::STATUS => d.status,
                    o if o >= reg::CONFIG => d.config(o - reg::CONFIG),
                    _ => 0,
                }
            }
            Self::Common(d) => {
                assert_eq!(offset, pci::common::DEVICE_FEATURE);
                let d = d.borrow();
                d.features[d.features_sel]
            }
            Self::Config(d) => d.borrow_mut().config(offset),
            Self::Notify(_) => panic!("read of the notification structure"),
        }
    }

    fn write32(&mut self, offset: usize, value: u32) {
        match self {
            Self::Mmio(d) => {
                let mut d = d.borrow_mut();
                match offset {
                    reg::DEVICE_FEATURES_SEL => d.features_sel = value as usize,
                    reg::DRIVER_FEATURES_SEL => d.driver_sel = value as usize,
                    reg::DRIVER_FEATURES => {
                        let sel = d.driver_sel;
                        d.driver[sel] = value;
                    }
                    reg::STATUS => d.set_status(value),
                    reg::QUEUE_SEL => assert_eq!(value, 0, "a disk has one queue"),
                    reg::QUEUE_NUM => d.num = value,
                    reg::QUEUE_READY => d.ready = value,
                    reg::QUEUE_DESC_LOW => d.set_ring(0, 0, value),
                    reg::QUEUE_DESC_HIGH => d.set_ring(0, 1, value),
                    reg::QUEUE_DRIVER_LOW => d.set_ring(1, 0, value),
                    reg::QUEUE_DRIVER_HIGH => d.set_ring(1, 1, value),
                    reg::QUEUE_DEVICE_LOW => d.set_ring(2, 0, value),
                    reg::QUEUE_DEVICE_HIGH => d.set_ring(2, 1, value),
                    reg::QUEUE_NOTIFY => d.notify(),
                    o => panic!("write of register {o:#x}"),
                }
            }
            Self::Common(d) => {
                let mut d = d.borrow_mut();
                match offset {
                    pci::common::DEVICE_FEATURE_SELECT => d.features_sel = value as usize,
                    pci::common::DRIVER_FEATURE_SELECT => d.driver_sel = value as usize,
                    pci::common::DRIVER_FEATURE => {
                        let sel = d.driver_sel;
                        d.driver[sel] = value;
                    }
                    o => {
                        let at = o - pci::common::QUEUE_DESC;
                        d.set_ring(at / 8, at % 8 / 4, value);
                    }
                }
            }
            _ => panic!("32-bit write of {offset:#x}"),
        }
    }

    fn read16(&mut self, offset: usize) -> u16 {
        let Self::Common(d) = self else {
            panic!("16-bit read of {offset:#x}");
        };
        let d = d.borrow();
        match offset {
            pci::common::QUEUE_SIZE => d.queue_max as u16,
            pci::common::QUEUE_ENABLE => d.ready as u16,
            pci::common::QUEUE_NOTIFY_OFF => 0,
            o => panic!("16-bit read of common register {o:#x}"),
        }
    }

    fn write16(&mut self, offset: usize, value: u16) {
        match self {
            Self::Common(d) => {
                let mut d = d.borrow_mut();
                match offset {
                    pci::common::QUEUE_SELECT => assert_eq!(value, 0, "a disk has one queue"),
                    pci::common::QUEUE_SIZE => d.num = value.into(),
                    pci::common::QUEUE_ENABLE => d.ready = value.into(),
                    o => panic!("16-bit write of common register {o:#x}"),
                }
            }
            Self::Notify(d) => d.borrow_mut().notify(),
            _ => panic!("16-bit write of {offset:#x}"),
        }
    }

    fn read8(&mut self, offset: usize) -> u8 {
        let (Self::Common(d), pci::common::DEVICE_STATUS) = (self, offset) else {
            panic!("8-bit read of {offset:#x}");
        };
        d.borrow().status as u8
    }

    fn write8(&mut self, offset: usize, value: u8) {
        let (Self::Common(d), pci::common::DEVICE_STATUS) = (self, offset) else {
            panic!("8-bit write of {offset:#x}");
        };
        d.borrow_mut().set_status(value.into());
    }

    fn barrier(&mut self) {}
}

/// The memory driver and disk share. The driver may touch its run only.
#[derive(Debug, Clone)]
struct Mem(Rc<RefCell<Disk>>);

fn in_run(phys: u64) {
    let end = RUN + FRAMES as u64 * FRAME;
    assert!((RUN..end).contains(&phys), "{phys:#x} is not the driver's");
}

impl PhysicalMemory for Mem {
    fn read_u64(&self, phys: u64) -> u64 {
        in_run(phys);
        self.0.borrow().mem.read_u64(phys)
    }
    fn write_u64(&mut self, phys: u64, value: u64) {
        in_run(phys);
        self.0.borrow_mut().mem.write_u64(phys, value);
    }
}

type Driver = VirtioBlk<Regs, Mem>;
type Shared = Rc<RefCell<Disk>>;

fn patient() -> bool {
    unreachable!("the device answers at once")
}

fn probe(disk: Disk) -> (Result<Driver, ProbeError>, Shared) {
    let d = Rc::new(RefCell::new(disk));
    let mut asked = 0;
    let mut give_up = || {
        asked += 1;
        asked == 1000
    };
    let blk = VirtioBlk::probe(Regs::Mmio(d.clone()), Mem(d.clone()), RUN, &mut give_up);
    (blk, d)
}

fn disk() -> (Driver, Shared) {
    let (blk, d) = probe(Disk::new());
    (blk.expect("probe"), d)
}

/// Submits `op` and polls it back: whether it succeeded, and its data if it
/// was a read.
fn run(blk: &mut Driver, op: Op<'_>) -> (bool, Vec<u8>) {
    let tag = blk.submit(op).expect("started");
    let done = blk.poll().expect("answered at once");
    assert_eq!(done.tag, tag);
    let blocks = match op {
        Op::Read { blocks, .. } if done.ok => blocks,
        _ => 0,
    };
    let mut data = Vec::new();
    for i in 0..blocks {
        let mut b = [0; BLOCK];
        done.block(i, &mut b);
        data.extend(b);
    }
    (done.ok, data)
}

fn pattern(seed: u8, blocks: usize) -> Vec<u8> {
    (0..blocks * BLOCK)
        .map(|i| (i / 7) as u8 ^ (i / BLOCK) as u8 ^ seed)
        .collect()
}

/// The whole blocks of `data`.
fn blocks_of(data: &[u8]) -> Vec<&[u8; BLOCK]> {
    data.as_chunks().0.iter().collect()
}

fn writes_and_reads(mut blk: Driver, d: &Shared) {
    assert_eq!(blk.blocks(), DISK as u64);
    assert_eq!(d.borrow().driver, [F_FLUSH, F_VERSION_1]);
    // More requests than the queue has entries, up to the last block.
    for round in 0..30u8 {
        let blocks = 1 + round as usize % REQUEST_MAX;
        let block = (DISK - blocks) as u64 - u64::from(round % 3);
        let data = pattern(round, blocks);
        let write = Op::Write {
            block,
            data: &blocks_of(&data),
        };
        assert!(run(&mut blk, write).0);
        assert!(run(&mut blk, Op::Flush).0);
        assert_eq!(run(&mut blk, Op::Read { block, blocks }), (true, data));
        let at = block * SECTORS;
        let served = std::mem::take(&mut d.borrow_mut().served);
        assert_eq!(served, [(T_OUT, at), (T_FLUSH, 0), (T_IN, at)]);
    }
    assert!(blk.poll().is_none(), "nothing in flight");
}

#[test]
fn blk_reads_what_it_wrote_over_mmio() {
    let (blk, d) = disk();
    writes_and_reads(blk, &d);
}

#[test]
fn blk_reads_what_it_wrote_over_pci() {
    let d = Rc::new(RefCell::new(Disk::new()));
    let (common, notify) = (Regs::Common(d.clone()), Regs::Notify(d.clone()));
    let transport = pci::Transport::new(common, notify, 8, 4, Regs::Config(d.clone()));
    let blk = VirtioBlk::probe_pci(transport, Mem(d.clone()), RUN, &mut patient);
    writes_and_reads(blk.expect("probe"), &d);
}

#[test]
fn blk_requests_finish_in_any_order() {
    let (mut blk, d) = disk();
    for block in 0..REQUESTS as u64 {
        let data = pattern(block as u8, 1);
        let write = Op::Write {
            block,
            data: &blocks_of(&data),
        };
        assert!(run(&mut blk, write).0);
    }
    d.borrow_mut().prompt = false;
    let tags: Vec<Tag> = (0..REQUESTS as u64)
        .map(|block| blk.submit(Op::Read { block, blocks: 1 }).unwrap())
        .collect();
    assert_eq!(blk.submit(Op::Flush), Err(Refused::Busy));
    assert!(blk.poll().is_none(), "nothing answered yet");
    // The newest first; each tag is free again once polled.
    for block in (0..REQUESTS).rev() {
        d.borrow_mut().serve(block);
        let done = blk.poll().expect("answered");
        assert_eq!((done.tag, done.ok), (tags[block], true));
        let mut b = [0; BLOCK];
        done.block(0, &mut b);
        assert_eq!(b[..], pattern(block as u8, 1));
    }
    assert!(blk.poll().is_none());
    assert!(blk.submit(Op::Flush).is_ok());
}

#[test]
fn blk_refuses_requests_outside_the_disk() {
    let (mut blk, d) = disk();
    let end = DISK as u64;
    let read = |block, blocks| Op::Read { block, blocks };
    let data = pattern(0, REQUEST_MAX + 1);
    let data = blocks_of(&data);
    let write = |block, blocks| Op::Write {
        block,
        data: &data[..blocks],
    };
    for op in [
        read(0, 0),
        read(0, REQUEST_MAX + 1),
        read(0, usize::MAX),
        read(end, 1),
        read(end - 1, 2),
        read(u64::MAX, 1),
        write(0, 0),
        write(0, data.len()),
        write(end - 1, 2),
    ] {
        assert_eq!(blk.submit(op), Err(Refused::Range), "{op:?}");
    }
    assert!(d.borrow().served.is_empty(), "the device saw none of them");
}

#[test]
fn blk_error_statuses_fail_the_request_only() {
    let (mut blk, d) = disk();
    let data = pattern(3, 2);
    let data = blocks_of(&data);
    let write = Op::Write {
        block: 0,
        data: &data,
    };
    // VIRTIO_BLK_S_IOERR, S_UNSUPP, and values that mean nothing.
    for status in [1, 2, 3, S_NONE] {
        d.borrow_mut().answer = status;
        assert!(!run(&mut blk, write).0);
        assert!(!run(&mut blk, Op::Flush).0);
    }
    d.borrow_mut().answer = S_OK;
    assert!(run(&mut blk, write).0, "the device goes on");
}

#[test]
fn blk_refuses_a_disk_it_cannot_rely_on() {
    let refused = |change: fn(&mut Disk)| {
        let mut disk = Disk::new();
        change(&mut disk);
        let (blk, d) = probe(disk);
        assert_eq!(d.borrow().ready, 0, "the device got no frame");
        blk.err()
    };
    let features = Some(ProbeError::Features);
    assert_eq!(refused(|d| d.features[0] = 0), features, "no flush");
    assert_eq!(refused(|d| d.features[0] |= F_RO), features, "read-only");
    assert_eq!(refused(|d| d.features[1] = 0), features, "legacy");
    let queue = Some(ProbeError::Queue(0));
    assert_eq!(refused(|d| d.queue_max = 32), queue, "a short queue");
    let no_answer = Some(ProbeError::NoAnswer);
    let stuck = |d: &mut Disk| (d.status, d.stuck) = (DRIVER_OK, true);
    assert_eq!(refused(stuck), no_answer, "never resets");
    assert_eq!(refused(|d| d.growing = true), no_answer, "never settles");
}

#[test]
fn blk_whole_blocks_of_an_uneven_disk() {
    let mut small = Disk::new();
    small.sectors = 3 * SECTORS - 1;
    assert_eq!(probe(small).0.unwrap().blocks(), 2);
}

/// A host reports an error once: a flush that succeeded may have been told
/// nothing because one beside it was. So it is handed over after those it
/// was in flight with, and before one started since.
#[test]
fn blk_a_flush_ends_after_those_beside_it() {
    let (mut blk, d) = disk();
    d.borrow_mut().prompt = false;
    let read = Op::Read {
        block: 0,
        blocks: 1,
    };
    let first = blk.submit(Op::Flush).unwrap();
    let second = blk.submit(Op::Flush).unwrap();
    let other = blk.submit(read).unwrap();
    let mut next = || blk.poll().map(|done| (done.tag, done.ok, done.flush));
    d.borrow_mut().serve(1);
    assert_eq!(next(), None, "the first may fail for it");
    d.borrow_mut().serve(1);
    assert_eq!(next(), Some((other, true, false)), "reads go on");
    let since = blk.submit(Op::Flush).unwrap();
    let mut next = || blk.poll().map(|done| (done.tag, done.ok, done.flush));
    assert_ne!(since, second, "not free yet");
    d.borrow_mut().answer = 1;
    d.borrow_mut().serve(0);
    assert_eq!(
        next(),
        Some((first, false, true)),
        "the failure comes first"
    );
    assert_eq!(next(), Some((second, true, true)));
    assert_eq!(next(), None);
    d.borrow_mut().answer = S_OK;
    d.borrow_mut().serve(0);
    assert_eq!(next(), Some((since, true, true)));

    // Lost with the device.
    let tags = [(); 2].map(|()| blk.submit(Op::Flush).unwrap());
    d.borrow_mut().serve(0);
    assert!(blk.poll().is_none());
    blk.lose();
    for tag in tags {
        let done = blk.poll().expect("handed over");
        assert_eq!((done.tag, done.ok, done.flush), (tag, false, true));
    }
    assert!(blk.poll().is_none());
}

#[test]
fn blk_a_device_that_never_answers_is_lost_without_a_wait() {
    let (mut blk, d) = disk();
    d.borrow_mut().prompt = false;
    let read = Op::Read {
        block: 0,
        blocks: 1,
    };
    let mut tags = vec![blk.submit(read).unwrap(), blk.submit(Op::Flush).unwrap()];
    assert!(blk.poll().is_none(), "poll returns at once");
    blk.lose();
    assert_eq!(blk.submit(read), Err(Refused::Lost));
    // An answer that comes too late changes nothing.
    d.borrow_mut().serve(0);
    while let Some(done) = blk.poll() {
        assert!(!done.ok);
        tags.retain(|&t| t != done.tag);
    }
    assert!(tags.is_empty(), "every request came back, failed");
    assert_eq!(blk.submit(read), Err(Refused::Lost));
}

#[test]
fn blk_a_device_that_answers_what_nobody_asked_is_lost() {
    // No request's head, a request not in flight, unknown numbers, and one
    // that is the request's but for its high bits.
    for id in [1, 3 * CHAIN as u32, 63, u32::MAX, 1 << 16, 64] {
        let (mut blk, d) = disk();
        d.borrow_mut().prompt = false;
        let tag = blk.submit(Op::Flush).unwrap();
        d.borrow_mut().give_back(id, 0);
        let done = blk.poll().expect("handed over");
        assert_eq!((done.tag, done.ok), (tag, false), "id {id}");
        assert_eq!(blk.submit(Op::Flush), Err(Refused::Lost));
    }
}

/// The buffer still holds what the request before read.
#[test]
fn blk_a_read_that_writes_less_than_asked_fails() {
    let (mut blk, d) = disk();
    let read = Op::Read {
        block: 0,
        blocks: 2,
    };
    assert!(run(&mut blk, read).0);
    for short in [1, 512, BLOCK as u32, 2 * BLOCK as u32] {
        d.borrow_mut().short = short;
        assert!(!run(&mut blk, read).0, "{short} bytes missing");
    }
    d.borrow_mut().short = 0;
    assert!(run(&mut blk, read).0, "the disk goes on");
}

#[test]
fn blk_only_what_a_read_asked_for_can_be_copied() {
    let copy = |op, answer, index| {
        let (mut blk, d) = disk();
        d.borrow_mut().answer = answer;
        blk.submit(op).unwrap();
        let done = blk.poll().unwrap();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            done.block(index, &mut [0; BLOCK]);
        }))
        .is_ok()
    };
    let read = Op::Read {
        block: 0,
        blocks: 2,
    };
    assert!(copy(read, S_OK, 1));
    assert!(!copy(read, S_OK, 2));
    assert!(!copy(read, 1, 0), "a read that failed");
    assert!(!copy(Op::Flush, S_OK, 0));
}

proptest! {
    /// Whatever the device puts in the rings, the driver stays in its own
    /// memory ([`in_run`]), hands every request back at most once, and
    /// hands the rest back once the device is given up.
    #[test]
    fn blk_hostile_device_cannot_confuse_the_driver(
        steps in prop::collection::vec(
            (any::<u8>(), 0u32..70, any::<u32>(), any::<u16>()), 1..80)
    ) {
        let (mut blk, d) = disk();
        d.borrow_mut().prompt = false;
        let mut flying = [false; REQUESTS];
        for (what, id, len, index) in steps {
            match what % 6 {
                0 | 1 => {
                    let block = u64::from(index) % DISK as u64;
                    let started = blk.submit(match index % 3 {
                        0 => Op::Flush,
                        _ => Op::Read { block, blocks: 1 },
                    });
                    if let Ok(tag) = started {
                        prop_assert!(!flying[tag], "a tag in flight");
                        flying[tag] = true;
                    }
                }
                2 => {
                    let mut d = d.borrow_mut();
                    d.answer = len as u8 & 3;
                    if !d.taken.is_empty() {
                        let i = id as usize % d.taken.len();
                        d.serve(i);
                    }
                }
                3 => d.borrow_mut().give_back(id, len),
                4 => {
                    let mut d = d.borrow_mut();
                    let used = d.rings[2];
                    d.mem.write_bytes(used + 2, &index.to_le_bytes());
                }
                _ => {
                    if let Some(done) = blk.poll() {
                        prop_assert!(flying[done.tag], "handed over twice");
                        flying[done.tag] = false;
                        if done.ok && !done.flush {
                            done.block(0, &mut [0; BLOCK]);
                        }
                    }
                }
            }
        }
        blk.lose();
        while let Some(done) = blk.poll() {
            prop_assert!(flying[done.tag] && !done.ok);
            flying[done.tag] = false;
        }
        prop_assert_eq!(flying, [false; REQUESTS]);
    }
}
