//! A memory balloon used only for free page reporting (virtio 1.2,
//! section 5.5; design D8 of `park-idle-cells`): the driver tells the
//! device which blocks of memory are free, and the VMM stops backing them.
//! Nothing is inflated or deflated: `VIRTIO_BALLOON_F_PAGE_REPORTING` is
//! negotiated, and the statistics queue only to number the queues as the
//! device does.
//!
//! A report is one chain of device-writable buffers, one per block, as
//! Linux sends them. The driver waits until the device has used the chain:
//! the blocks may be handed out again from then on.

use crate::{
    BALLOON_DEVICE, DESC_F_WRITE, DeviceRegisters, PhysicalMemory, ProbeError, QUEUE_SIZE, Queue,
    Transport, mmio, negotiate, pci, ring,
};

/// `VIRTIO_BALLOON_F_STATS_VQ`.
const F_STATS_VQ: u32 = 1 << 1;
/// `VIRTIO_BALLOON_F_PAGE_REPORTING`.
const F_PAGE_REPORTING: u32 = 1 << 5;
/// Bytes of a block reported: 2 MiB.
pub const BLOCK: u64 = 2 << 20;
/// Blocks in one report, at most (Linux's `PAGE_REPORTING_CAPACITY`).
pub const REPORT_MAX: usize = SIZE as usize;
/// Entries of each queue: the reporting queue's size on QEMU and Cloud
/// Hypervisor.
const SIZE: u16 = 32;
const _: () = assert!(SIZE <= QUEUE_SIZE);
/// Frames [`VirtioBalloon::probe`] takes: the rings of the inflate, deflate
/// and reporting queues.
pub const FRAMES: usize = 3;

/// A balloon device that takes reports of free memory.
#[derive(Debug)]
pub struct VirtioBalloon<R, M> {
    regs: Transport<R>,
    mem: M,
    queue: Queue,
}

impl<R: DeviceRegisters, M: PhysicalMemory> VirtioBalloon<R, M> {
    /// Brings up the virtio-mmio balloon behind `regs`, taking the frame of
    /// its reporting queue from `alloc` (never returned).
    pub fn probe(
        regs: R,
        mem: M,
        alloc: &mut dyn FnMut() -> Option<u64>,
    ) -> Result<Self, ProbeError> {
        Self::start(mmio(regs, BALLOON_DEVICE)?, mem, alloc)
    }

    /// Brings up the modern virtio-pci balloon `transport` reaches.
    pub fn probe_pci(
        transport: pci::Transport<R>,
        mem: M,
        alloc: &mut dyn FnMut() -> Option<u64>,
    ) -> Result<Self, ProbeError> {
        Self::start(Transport::Pci(transport), mem, alloc)
    }

    /// Driver initialization (virtio 1.2, section 3.1.1). The statistics
    /// queue is taken if offered, as Linux takes it: QEMU always has it at
    /// index 2 and reports on 3, as Cloud Hypervisor does once it is
    /// negotiated; Firecracker without statistics reports on 2. Cloud
    /// Hypervisor also wants the inflate and deflate queues enabled; they
    /// are never used. The statistics queue stays disabled.
    fn start(
        mut regs: Transport<R>,
        mut mem: M,
        alloc: &mut dyn FnMut() -> Option<u64>,
    ) -> Result<Self, ProbeError> {
        let features = negotiate(&mut regs, F_PAGE_REPORTING | F_STATS_VQ)?;
        if features & F_PAGE_REPORTING == 0 {
            return Err(ProbeError::Features);
        }
        let index = 2 + u16::from(features & F_STATS_VQ != 0);
        for q in [0, 1] {
            ring(&mut regs, &mut mem, alloc, q, SIZE)?;
        }
        let queue = ring(&mut regs, &mut mem, alloc, index, SIZE)?;
        regs.set_status(crate::ACKNOWLEDGE | crate::DRIVER | crate::FEATURES_OK | crate::DRIVER_OK);
        Ok(Self { regs, mem, queue })
    }

    /// Reports the free 2 MiB blocks at `blocks` (at most [`REPORT_MAX`])
    /// and waits until the device has used them: the caller must not touch
    /// them before this returns.
    pub fn report(&mut self, blocks: &[u64]) {
        assert!(blocks.len() <= REPORT_MAX, "{} blocks", blocks.len());
        let Some(last) = blocks.len().checked_sub(1) else {
            return;
        };
        for (id, &at) in blocks.iter().enumerate() {
            self.queue.describe_at(
                &mut self.mem,
                id as u16,
                at,
                BLOCK as u32,
                DESC_F_WRITE,
                id != last,
            );
        }
        self.queue.offer(&mut self.mem, 0);
        self.queue.publish(&mut self.mem, &mut self.regs);
        loop {
            self.regs.barrier();
            if self.queue.take_used(&self.mem).is_some() {
                return;
            }
            core::hint::spin_loop();
        }
    }
}

#[cfg(test)]
mod tests;
