//! Host tests against a simulated virtio-mmio balloon that takes reports
//! as a VMM does: it reads the chain on the reporting queue and gives it
//! back used.

use super::*;
use crate::{F_VERSION_1, FEATURES_OK, MAGIC, reg};
use rhizo_hal::testing::FakePhysicalMemory;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Default, Clone, Copy)]
struct QueueState {
    ready: u32,
    num: u16,
    desc: u64,
    avail: u64,
    used: u64,
    next: u16,
}

/// A report: its queue, and its buffers' addresses, lengths and flags.
type Report = (usize, Vec<(u64, u32, u16)>);

#[derive(Debug)]
struct Balloon {
    mem: FakePhysicalMemory,
    /// Queues the device has (inflate, deflate, then the others).
    queues: usize,
    features: [u32; 2],
    driver: [u32; 2],
    features_sel: usize,
    driver_sel: usize,
    status: u32,
    queue_sel: usize,
    state: [QueueState; 5],
    reports: Vec<Report>,
    /// Keeps every chain it is given, as a device that never answers.
    stalled: bool,
}

impl Balloon {
    fn new(queues: usize, features: u32) -> Self {
        Self {
            mem: FakePhysicalMemory::new(),
            queues,
            features: [features, F_VERSION_1],
            driver: [0; 2],
            features_sel: 0,
            driver_sel: 0,
            status: 0,
            queue_sel: 0,
            state: [QueueState::default(); 5],
            reports: Vec::new(),
            stalled: false,
        }
    }

    fn read16(&self, at: u64) -> u16 {
        let mut b = [0u8; 2];
        self.mem.read_bytes(at, &mut b);
        u16::from_le_bytes(b)
    }

    /// Takes every chain offered on queue `q` and gives it back used.
    fn notify(&mut self, q: usize) {
        if self.stalled {
            self.reports.push((q, Vec::new()));
            return;
        }
        let s = self.state[q];
        let mut next = s.next;
        while self.read16(s.avail + 2) != next {
            let head = self.read16(s.avail + 4 + u64::from(next % s.num) * 2);
            let mut chain = Vec::new();
            let mut id = head;
            loop {
                let mut d = [0u8; 16];
                self.mem.read_bytes(s.desc + u64::from(id) * 16, &mut d);
                let addr = u64::from_le_bytes(d[..8].try_into().unwrap());
                let len = u32::from_le_bytes(d[8..12].try_into().unwrap());
                let flags = u16::from_le_bytes(d[12..14].try_into().unwrap());
                chain.push((addr, len, flags & !crate::DESC_F_NEXT, flags));
                if flags & crate::DESC_F_NEXT == 0 {
                    break;
                }
                id = u16::from_le_bytes(d[14..16].try_into().unwrap());
            }
            self.reports
                .push((q, chain.iter().map(|&(a, l, f, _)| (a, l, f)).collect()));
            let idx = self.read16(s.used + 2);
            let slot = s.used + 4 + u64::from(idx % s.num) * 8;
            let mut e = [0u8; 8];
            e[..4].copy_from_slice(&u32::from(head).to_le_bytes());
            self.mem.write_bytes(slot, &e);
            self.mem
                .write_bytes(s.used + 2, &idx.wrapping_add(1).to_le_bytes());
            next = next.wrapping_add(1);
        }
        self.state[q].next = next;
    }
}

#[derive(Debug, Clone)]
struct Regs(Rc<RefCell<Balloon>>);

impl DeviceRegisters for Regs {
    fn read32(&mut self, offset: usize) -> u32 {
        let d = self.0.borrow();
        match offset {
            reg::MAGIC => MAGIC,
            reg::VERSION => 2,
            reg::DEVICE_ID => BALLOON_DEVICE,
            reg::DEVICE_FEATURES => d.features[d.features_sel],
            reg::QUEUE_NUM_MAX if d.queue_sel < d.queues => 32,
            reg::QUEUE_READY => d.state[d.queue_sel.min(4)].ready,
            reg::STATUS => d.status,
            _ => 0,
        }
    }

    fn write32(&mut self, offset: usize, value: u32) {
        let mut d = self.0.borrow_mut();
        let q = d.queue_sel.min(4);
        let set_low = |r: &mut u64, v: u32| *r = (*r & !0xffff_ffff) | u64::from(v);
        let set_high = |r: &mut u64, v: u32| *r = (*r & 0xffff_ffff) | u64::from(v) << 32;
        match offset {
            reg::DEVICE_FEATURES_SEL => d.features_sel = value as usize,
            reg::DRIVER_FEATURES_SEL => d.driver_sel = value as usize,
            reg::DRIVER_FEATURES => {
                let sel = d.driver_sel;
                d.driver[sel] = value;
            }
            reg::STATUS => d.status = value,
            reg::QUEUE_SEL => d.queue_sel = value as usize,
            reg::QUEUE_NUM => d.state[q].num = value as u16,
            reg::QUEUE_READY => d.state[q].ready = value,
            reg::QUEUE_DESC_LOW => set_low(&mut d.state[q].desc, value),
            reg::QUEUE_DESC_HIGH => set_high(&mut d.state[q].desc, value),
            reg::QUEUE_DRIVER_LOW => set_low(&mut d.state[q].avail, value),
            reg::QUEUE_DRIVER_HIGH => set_high(&mut d.state[q].avail, value),
            reg::QUEUE_DEVICE_LOW => set_low(&mut d.state[q].used, value),
            reg::QUEUE_DEVICE_HIGH => set_high(&mut d.state[q].used, value),
            reg::QUEUE_NOTIFY => d.notify(value as usize),
            _ => {}
        }
    }

    fn read16(&mut self, _: usize) -> u16 {
        unreachable!("virtio-mmio registers are 32-bit")
    }

    fn write16(&mut self, _: usize, _: u16) {
        unreachable!("virtio-mmio registers are 32-bit")
    }

    fn read8(&mut self, _: usize) -> u8 {
        unreachable!("virtio-mmio registers are 32-bit")
    }

    fn write8(&mut self, _: usize, _: u8) {
        unreachable!("virtio-mmio registers are 32-bit")
    }

    fn barrier(&mut self) {}
}

#[derive(Debug, Clone)]
struct Mem(Rc<RefCell<Balloon>>);

impl PhysicalMemory for Mem {
    fn read_u64(&self, phys: u64) -> u64 {
        self.0.borrow().mem.read_u64(phys)
    }
    fn write_u64(&mut self, phys: u64, value: u64) {
        self.0.borrow_mut().mem.write_u64(phys, value);
    }
}

type Probed = Result<VirtioBalloon<Regs, Mem>, ProbeError>;

fn balloon(device: Balloon) -> (Probed, Rc<RefCell<Balloon>>) {
    let shared = Rc::new(RefCell::new(device));
    let mut next = 0x10_0000u64;
    let mut alloc = || {
        next += 0x1000;
        Some(next)
    };
    let b = VirtioBalloon::probe(Regs(shared.clone()), Mem(shared.clone()), &mut alloc);
    (b, shared)
}

/// `VIRTIO_BALLOON_F_STATS_VQ`, offered by QEMU and Cloud Hypervisor.
const STATS: u32 = 1 << 1;

#[test]
fn balloon_reports_blocks_on_the_queue_after_statistics() {
    // QEMU and Cloud Hypervisor: inflate, deflate, statistics, reporting;
    // Firecracker without statistics: inflate, deflate, reporting.
    for (offered, reporting) in [(F_PAGE_REPORTING | STATS, 3), (F_PAGE_REPORTING, 2)] {
        let (b, dev) = balloon(Balloon::new(reporting + 1, offered));
        let mut b = b.expect("probe");
        {
            let d = dev.borrow();
            assert_eq!(d.driver, [offered, F_VERSION_1]);
            assert_eq!(d.status & FEATURES_OK, FEATURES_OK);
            // Every queue up to the reporting one, as Cloud Hypervisor 54
            // hands the enabled ones out in order.
            assert!(d.state[..=reporting].iter().all(|s| s.ready == 1));
            assert_eq!(d.state[reporting].num, 32);
        }
        let blocks = [0x4000_0000, 0x4060_0000, 0x4020_0000];
        for _ in 0..40 {
            assert!(b.report(&blocks, &mut || unreachable!("used at once")));
        }
        assert!(b.report(&[], &mut || unreachable!()));
        assert!(b.report(&blocks[..1], &mut || unreachable!()));
        let d = dev.borrow();
        let want = |at: &[u64]| -> Vec<(u64, u32, u16)> {
            at.iter()
                .map(|&a| (a, BLOCK as u32, DESC_F_WRITE))
                .collect()
        };
        assert_eq!(d.reports.len(), 41, "one chain per report, none when empty");
        assert!(
            d.reports[..40]
                .iter()
                .all(|r| *r == (reporting, want(&blocks)))
        );
        assert_eq!(d.reports[40], (reporting, want(&blocks[..1])));
    }
}

#[test]
fn balloon_without_page_reporting_is_refused() {
    let (b, _) = balloon(Balloon::new(3, STATS));
    assert_eq!(b.err(), Some(ProbeError::Features));
    let (b, _) = balloon(Balloon::new(3, F_PAGE_REPORTING | STATS));
    assert_eq!(b.err(), Some(ProbeError::Queue(3)), "no reporting queue");
}

#[test]
fn a_report_the_device_never_answers_is_given_up() {
    let (b, dev) = balloon(Balloon::new(4, F_PAGE_REPORTING | STATS));
    let mut b = b.expect("probe");
    dev.borrow_mut().stalled = true;
    let mut asked = 0;
    let mut give_up = || {
        asked += 1;
        asked == 1000
    };
    assert!(!b.report(&[0x4000_0000], &mut give_up), "given up");
    assert_eq!(asked, 1000, "waited until told to stop");
    assert!(
        !b.report(&[0x4020_0000], &mut || unreachable!("not sent")),
        "nothing more is reported"
    );
    assert_eq!(dev.borrow().reports.len(), 1, "one notification only");
}

/// Change `check-used-buffers`: an entry that names another descriptor than
/// the report's first is no answer to it; the blocks are not handed out
/// while the device may still discard them.
#[test]
fn a_report_is_answered_by_its_own_buffer_only() {
    let (b, dev) = balloon(Balloon::new(4, F_PAGE_REPORTING | STATS));
    let mut b = b.expect("probe");
    dev.borrow_mut().stalled = true;
    let mut answered = false;
    let mut give_up = || {
        let mut d = dev.borrow_mut();
        let used = d.state[3].used;
        d.mem.write_bytes(used + 4, &32u32.to_le_bytes());
        d.mem.write_bytes(used + 2, &1u16.to_le_bytes());
        std::mem::replace(&mut answered, true)
    };
    assert!(!b.report(&[0x4000_0000], &mut give_up), "given up");
}
