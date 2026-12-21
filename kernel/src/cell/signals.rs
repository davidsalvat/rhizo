//! Delivering signals to a cell's threads (change `add-signals`, design D4
//! and D5): on the slow paths only, the start of a thread's turn on a CPU,
//! a call that made a signal deliverable (`Outcome::Signal`) and a timer
//! interrupt, never on the return of an ordinary call. What a delivery
//! does is `rhizo-abi`'s; this file gives it the cell's memory and keeps
//! the CPU's FP/SIMD registers in step. It also holds the AArch64 return
//! page.

use super::*;
use rhizo_abi::Delivered;
use rhizo_hal::PhysicalMemory;

/// Delivers what the current thread of `live` (whose key is `key`, see
/// [`fp_key`]) can take now, through the TLB of `gang` when other CPUs may
/// run the cell's code. Returns the signal the cell ends by, if one ends
/// it. After a handler is entered the CPU's FP/SIMD registers no longer
/// hold the thread's state: the caller loads it again ([`fp_enter`]).
#[cold]
#[inline(never)]
pub(super) fn deliver(live: &mut Live, gang: Option<(&Gang, usize)>, key: u64) -> Option<u8> {
    let pt = PageTable::<Format>::from_root(live.cell.root);
    let mut services = KernelServices {
        capture: live.output.as_mut(),
        echo: live.echo,
        random: &mut live.random,
        fp_in_cpu: fp_owner() == key,
    };
    let (mut tlb, mut pager_tlb) = (CellTlb::new(gang), CellTlb::new(gang));
    let delivered = sharing(live.shares, || {
        let mut sockets = CallNet::default();
        let mut cx = Context {
            pt,
            mem: &mut DirectMap,
            tlb: &mut tlb,
            frames: &mut cell_frames(&live.frames),
            services: &mut services,
            fs: &mut live.fs,
            net: &mut sockets,
            deadline: None,
            pager: &mut CellPager(&mut live.demand, &mut pager_tlb, &live.frames),
            pages: &mut KernelPages,
        };
        live.abi.deliver(&mut live.cell, &mut cx)
    });
    match delivered {
        Delivered::Nothing => None,
        Delivered::Handler => {
            if fp_owner() == key {
                set_fp_owner(FP_STALE);
            }
            None
        }
        Delivered::Ends(sig) => Some(sig),
    }
}

/// The frame of the AArch64 return page (design D5): `mov x8, #139` (the
/// number of `rt_sigreturn`) then `svc #0`, where a handler without
/// `SA_RESTORER` returns. One frame for every cell, filled the first time
/// a handler needs it and kept: the kernel holds a reference of its own,
/// and its references credit nothing (as page cache frames), so mapping
/// it costs a cell no memory. 0 until then.
static RETURN_PAGE: Global<u64> = Global::new(0);

/// The return page's frame with a reference for the mapping that takes it;
/// `None` if no frame is left for it.
pub(super) fn return_page() -> Option<u64> {
    RETURN_PAGE.with(|page| {
        if *page == 0 {
            let phys = KernelFrames.alloc()?;
            let mut code = [0u8; FRAME_SIZE as usize];
            code[..4].copy_from_slice(&0xd280_1168u32.to_le_bytes()); // mov x8, #139
            code[4..8].copy_from_slice(&0xd400_0001u32.to_le_bytes()); // svc #0
            DirectMap.write_pages(phys, &code);
            user::sync_code(DirectMap::virt(phys), FRAME_SIZE);
            keep(phys);
            *page = phys;
        }
        KernelFrames.share(*page);
        Some(*page)
    })
}
