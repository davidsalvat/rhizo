//! The kernel's global allocator, backed by physical frames.

use crate::memory::{DirectMap, with_frames};
use crate::sync::Global;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::NonNull;
use rhizo_mm::DIRECT_MAP_BASE;
use rhizo_mm::heap::{Heap, PageSource};

/// Pages for the heap: contiguous frames, used through the direct map.
/// Single pages (most of them carved into small blocks, kept until the heap
/// trims) and runs of several come from the top of memory, so they do not
/// split the free runs that large allocations such as snapshots need, nor
/// the 2 MiB blocks cells free and reports give back (design D4 of
/// `report-what-stays-free`).
#[derive(Debug)]
struct FramePages;

impl PageSource for FramePages {
    fn alloc_pages(&mut self, count: usize) -> Option<NonNull<u8>> {
        let phys = with_frames(|f| {
            let phys = match count {
                1 => f.alloc_high(),
                _ => f.alloc_contiguous_high(count),
            };
            #[cfg(feature = "cells")]
            if phys.is_some() {
                crate::memory::heap_took(count);
                #[cfg(feature = "ktest")]
                crate::memory::look_past(f);
            }
            phys
        })
        .flatten();
        #[cfg(feature = "cells")]
        let Some(phys) = phys else {
            let pages = window::alloc(count);
            if pages.is_some() {
                crate::memory::heap_took(count);
                #[cfg(feature = "ktest")]
                with_frames(|f| crate::memory::look_past(f));
            }
            return pages;
        };
        #[cfg(not(feature = "cells"))]
        let phys = phys?;
        NonNull::new(DirectMap::virt(phys) as *mut u8)
    }

    unsafe fn free_pages(&mut self, ptr: NonNull<u8>, count: usize) {
        #[cfg(feature = "cells")]
        if window::contains(ptr) {
            return window::free(ptr, count);
        }
        let phys = ptr.as_ptr() as u64 - DIRECT_MAP_BASE;
        with_frames(|f| f.free_contiguous(phys, count));
    }
}

/// Large heap allocations when no run of contiguous frames is left (design
/// D7 of `add-smp-scheduling`): single frames mapped one after the other in
/// a window of the kernel half. Addresses are handed out once and never
/// reused, so no CPU can reach new memory through a stale translation of a
/// freed allocation.
#[cfg(feature = "cells")]
pub mod window {
    use crate::arch::cpu::CpuTlb;
    use crate::memory::{self, DirectMap, with_frames};
    use core::ptr::NonNull;
    use core::sync::atomic::{AtomicU64, Ordering};
    use rhizo_hal::PhysicalMemory;
    use rhizo_mm::FRAME_SIZE;
    use rhizo_mm::paging::PageFlags;

    /// The window: one top-level entry (512 GiB) of the kernel half.
    pub const BASE: u64 = 0xffff_9000_0000_0000;
    pub const END: u64 = BASE + (512 << 30);
    /// Next address handed out.
    static NEXT: AtomicU64 = AtomicU64::new(BASE);

    /// Creates the window's tables, so cell roots that copy the kernel's
    /// top-level entries (x86_64) see what is mapped there later. Call
    /// before the first cell exists.
    pub fn init() {
        let phys = with_frames(|f| f.alloc()).flatten().expect("a frame");
        memory::map_page(BASE, phys, PageFlags::WRITABLE | PageFlags::NO_EXECUTE)
            .expect("map the heap window");
        let _ = memory::unmap_page(BASE);
        with_frames(|f| f.free(phys));
    }

    pub(super) fn contains(ptr: NonNull<u8>) -> bool {
        (BASE..END).contains(&(ptr.as_ptr() as u64))
    }

    pub(super) fn alloc(count: usize) -> Option<NonNull<u8>> {
        let len = count as u64 * FRAME_SIZE;
        let start = NEXT.fetch_add(len, Ordering::Relaxed);
        if start + len > END {
            return None;
        }
        for (i, virt) in (start..start + len)
            .step_by(FRAME_SIZE as usize)
            .enumerate()
        {
            let mapped = with_frames(|f| f.alloc())
                .flatten()
                .filter(|&phys| {
                    let flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
                    let ok = memory::map_page(virt, phys, flags).is_ok();
                    if !ok {
                        with_frames(|f| f.free(phys));
                    }
                    ok
                })
                .is_some();
            if !mapped {
                unmap(start, i);
                return None;
            }
        }
        NonNull::new(start as *mut u8)
    }

    pub(super) fn free(ptr: NonNull<u8>, count: usize) {
        unmap(ptr.as_ptr() as u64, count);
    }

    /// Page tables the window has, neither free nor pages of the heap: two
    /// from [`init`] go once it is first used and freed (tests).
    #[cfg(feature = "ktest")]
    pub fn tables() -> usize {
        let slot = (BASE >> 39) % 512;
        memory::kernel_tables().tables_below(&DirectMap, slot..slot + 1)
    }

    /// Tables taken out of the window, not yet freed: a list linked through
    /// their first entry (a frame address: never a valid entry), 0 at its
    /// end. Changed under the heap's lock.
    static RETIRED: AtomicU64 = AtomicU64::new(0);

    /// Unmaps `count` pages from `start` and frees their frames, and retires
    /// the tables left empty (design D3 of `add-heap-trim`): addresses are
    /// never reused, so they would never map anything again.
    fn unmap(start: u64, count: usize) {
        for i in 0..count as u64 {
            if let Ok(phys) = memory::unmap_page(start + i * FRAME_SIZE) {
                with_frames(|f| f.free(phys));
            }
        }
        let end = start + count as u64 * FRAME_SIZE;
        memory::kernel_tables().free_empty_tables(
            &mut DirectMap,
            &mut CpuTlb,
            start..end,
            &mut |table| {
                DirectMap.write_u64(table, RETIRED.load(Ordering::Relaxed));
                RETIRED.store(table, Ordering::Relaxed);
            },
        );
        reclaim();
    }

    /// Frees the retired tables once every CPU has flushed its
    /// paging-structure caches (`smp::flush_everywhere`): until then a CPU
    /// may still hold an upper entry pointing at one, and walk through it
    /// speculatively, so its frame must not hold anything else. During a
    /// host run the other CPUs cannot be asked: the tables wait for its end.
    pub(super) fn reclaim() {
        if RETIRED.load(Ordering::Relaxed) == 0 || !crate::smp::flush_everywhere() {
            return;
        }
        let mut table = RETIRED.swap(0, Ordering::Relaxed);
        while table != 0 {
            let next = DirectMap.read_u64(table);
            with_frames(|f| f.free(table));
            table = next;
        }
    }
}

struct KernelAllocator {
    heap: Global<Heap<FramePages>>,
}

// SAFETY: `Heap` upholds the `GlobalAlloc` contract (aligned, non-overlapping
// blocks, null on failure), and `Global` serializes access.
unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.heap.with(|heap| heap.alloc(layout))
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded from the caller's `GlobalAlloc::dealloc` contract.
        self.heap.with(|heap| unsafe { heap.dealloc(ptr, layout) })
    }

    /// In place where it only gives pages back (design D3 of
    /// `resume-files-once`).
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let shorter = size < layout.size()
            // SAFETY: forwarded from the caller's `GlobalAlloc::realloc`
            // contract.
            && self.heap.with(|heap| unsafe { heap.shrink(ptr, layout, size) });
        if shorter {
            return ptr;
        }
        // SAFETY: the caller guarantees that `size` is a layout's, not zero.
        let new = unsafe { self.alloc(Layout::from_size_align_unchecked(size, layout.align())) };
        if !new.is_null() {
            // SAFETY: both blocks hold that many bytes, and are apart; the old
            // one is the caller's to give back.
            unsafe {
                ptr.copy_to_nonoverlapping(new, size.min(layout.size()));
                self.dealloc(ptr, layout);
            }
        }
        new
    }
}

#[global_allocator]
static ALLOCATOR: KernelAllocator = KernelAllocator {
    heap: Global::new(Heap::new(FramePages)),
};

/// How often CPUs waited for the kernel heap (spec `profiling`).
#[cfg(all(feature = "bench-cell", feature = "profile"))]
pub fn contention() -> rhizo_core::sync::Contention {
    ALLOCATOR.heap.contention()
}

/// Gives the heap's wholly free pages back to the frame allocator if it is
/// due (`Heap::trim_if_due`): called where many allocations may just have
/// gone, as when a cell ends.
#[cfg(feature = "cells")]
pub fn trim_if_due() {
    ALLOCATOR.heap.with(|heap| heap.trim_if_due());
}

/// `take`, refused for want of free frames, again if the heap gave idle pages
/// back (`Heap::trim_small`, which bounds how often it looks): they lie
/// wherever there was a frame when the memory was full, and each keeps a
/// 2 MiB block in pieces (change `trim-heap-for-large-pages`). A larger heap
/// is trimmed as cells end ([`trim_if_due`]), not here. For callers outside
/// the frame allocator's lock, which the heap takes under its own.
#[cfg(feature = "cells")]
#[cold]
#[inline(never)]
pub fn trimmed_for<T>(take: impl FnOnce() -> Option<T>) -> Option<T> {
    let trimmed = ALLOCATOR.heap.with(|heap| heap.trim_small());
    #[cfg(feature = "ktest")]
    TRIMS.fetch_add(u64::from(trimmed), core::sync::atomic::Ordering::Relaxed);
    trimmed.then(take).flatten()
}

/// Gives back every idle page, for a test that then takes all memory: they
/// would serve a request it wants refused ([`trimmed_for`]).
#[cfg(feature = "ktest")]
pub fn trim() {
    ALLOCATOR.heap.with(|heap| heap.trim());
}

/// Times [`trimmed_for`] gave pages back.
#[cfg(feature = "ktest")]
pub static TRIMS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Frees the page tables the window of large allocations retired, now that
/// every CPU can be asked to flush (after a host run).
#[cfg(feature = "cells")]
pub fn reclaim_tables() {
    ALLOCATOR.heap.with(|_| window::reclaim());
}

/// Pages the kernel heap holds and its live allocations.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn stats() -> rhizo_mm::heap::HeapStats {
    ALLOCATOR.heap.with(|heap| heap.stats())
}
