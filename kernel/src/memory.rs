//! Kernel memory setup: memory map → frames → stage-2 page tables → heap.

use crate::arch::boot::layout;
use crate::arch::cpu::{self, CpuTlb};
use crate::arch::mem;
use crate::arch::platform::{self, Format};
use crate::sync::Global;
#[cfg(feature = "ktest")]
use core::sync::atomic::AtomicI64;
#[cfg(feature = "cells")]
use core::sync::atomic::AtomicU8;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(feature = "cells")]
use rhizo_cell::quota::Reserve;
#[cfg(feature = "cells")]
use rhizo_core::smp::MAX_CPUS;
use rhizo_hal::PhysicalMemory;
use rhizo_mm::frames::FrameAllocator;
use rhizo_mm::paging::{MapError, PageFlags, PageSize, PageTable, Translation, UnmapError};
use rhizo_mm::{DIRECT_MAP_BASE, FRAME_SIZE, MAX_PHYS, align_down, align_up};

const BITMAP_WORDS: usize = (MAX_PHYS / FRAME_SIZE / 64) as usize;

/// Physical memory accessed through the direct map.
#[derive(Debug, Clone, Copy)]
pub struct DirectMap;

impl DirectMap {
    /// Virtual address of physical address `phys`.
    pub const fn virt(phys: u64) -> u64 {
        DIRECT_MAP_BASE + phys
    }
}

impl PhysicalMemory for DirectMap {
    fn read_u64(&self, phys: u64) -> u64 {
        // SAFETY: all RAM below 4 GiB is mapped at DIRECT_MAP_BASE (stage 1 and
        // stage 2), callers only pass RAM addresses, and they are 8-aligned.
        unsafe { (Self::virt(phys) as *const u64).read() }
    }

    fn write_u64(&mut self, phys: u64, value: u64) {
        // SAFETY: as for `read_u64`; page-table and frame memory written here
        // is owned by the memory subsystem.
        unsafe { (Self::virt(phys) as *mut u64).write(value) }
    }

    fn zero_frame(&mut self, frame: u64) {
        let _copy = copying();
        // SAFETY: the frame is 4 KiB-aligned RAM (normal memory), mapped
        // through the direct map, and owned by the caller.
        unsafe { mem::zero_page(Self::virt(frame) as *mut u8) }
    }

    fn is_zero_frame(&self, frame: u64) -> bool {
        #[cfg(feature = "cells")]
        crate::prof::add(crate::prof::Count::ZeroLooks, 1);
        (0..FRAME_SIZE).step_by(64).all(|line| {
            let words = (0..64).step_by(8);
            words.fold(0, |all, at| all | self.read_u64(frame + line + at)) == 0
        })
    }

    fn zero(&mut self, phys: u64, len: u64) {
        let _copy = copying();
        // SAFETY: as for `write_u64`; the range is RAM owned by the caller.
        unsafe { core::ptr::write_bytes(Self::virt(phys) as *mut u8, 0, len as usize) }
    }

    fn read_bytes(&self, phys: u64, out: &mut [u8]) {
        let _copy = copying();
        let src = Self::virt(phys) as *const u8;
        // SAFETY: as for `read_u64`; the range is RAM owned by the caller and
        // does not overlap `out` (kernel heap or stack).
        unsafe { core::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), out.len()) }
    }

    fn bytes_at(&self, phys: u64, len: usize) -> Option<&[u8]> {
        // SAFETY: as for `read_u64`; the range is RAM owned by the caller,
        // who does not write it while the slice lives (the trait's
        // contract).
        Some(unsafe { core::slice::from_raw_parts(Self::virt(phys) as *const u8, len) })
    }

    fn write_bytes(&mut self, phys: u64, data: &[u8]) {
        let _copy = copying();
        let dst = Self::virt(phys) as *mut u8;
        // SAFETY: as for `write_u64`; the range is RAM owned by the caller and
        // does not overlap `data`.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len()) }
    }

    fn read_pages(&self, phys: u64, out: &mut [u8]) {
        let _copy = copying();
        let src = Self::virt(phys) as *const u8;
        // SAFETY: as for `read_bytes`.
        unsafe { copy(out.as_mut_ptr(), src, out.len()) }
    }

    fn write_pages(&mut self, phys: u64, data: &[u8]) {
        let _copy = copying();
        let dst = Self::virt(phys) as *mut u8;
        // SAFETY: as for `write_bytes`.
        unsafe { copy(dst, data.as_ptr(), data.len()) }
    }

    fn copy(&mut self, from: u64, to: u64, len: u64) {
        let _copy = copying();
        // SAFETY: both ranges are RAM mapped through the direct map, owned by
        // the caller, and do not overlap.
        unsafe {
            copy(
                Self::virt(to) as *mut u8,
                Self::virt(from) as *const u8,
                len as usize,
            )
        }
    }
}

/// Copies `len` bytes from `src` to `dst`: whole pages with the
/// architecture's page copy, anything else with `memcpy` (change
/// `fast-mem-primitives`).
///
/// # Safety
/// As for `core::ptr::copy_nonoverlapping`, on normal memory.
#[inline]
unsafe fn copy(dst: *mut u8, src: *const u8, len: usize) {
    // Callers pass whole pages; anything else is copied all the same.
    if len < PAGE || !len.is_multiple_of(PAGE) {
        // SAFETY: guaranteed by the caller.
        return unsafe { core::ptr::copy_nonoverlapping(src, dst, len) };
    }
    // SAFETY: guaranteed by the caller; the page copy takes any alignment.
    unsafe { mem::copy_pages(dst, src, len / PAGE) }
}

/// The unit of the architecture's zero and copy primitives.
const PAGE: usize = FRAME_SIZE as usize;

/// Accounts the time of a copy as such (spec `profiling`) in profile
/// builds, until the returned value is dropped.
#[inline]
fn copying() -> impl Sized {
    #[cfg(feature = "profile")]
    return crate::cost::scope(rhizo_prof::Part::Copy);
    #[cfg(not(feature = "profile"))]
    ()
}

static BITMAP: Global<[u64; BITMAP_WORDS]> = Global::new([0; BITMAP_WORDS]);
/// Two bits per 2 MiB block: freed since the last period, and before it
/// (`FrameAllocator::track_touched`, design D8 of `park-idle-cells`).
const TOUCHED_WORDS: usize = 2 * BITMAP_WORDS.div_ceil(rhizo_mm::frames::BLOCK_FRAMES);
static TOUCHED: Global<[u64; TOUCHED_WORDS]> = Global::new([0; TOUCHED_WORDS]);
/// One bit per 2 MiB block: the host used a report of it
/// (`FrameAllocator::track_reported`, design D2 of `report-what-stays-free`).
const REPORTED_WORDS: usize = TOUCHED_WORDS / 2;
static REPORTED: Global<[u64; REPORTED_WORDS]> = Global::new([0; REPORTED_WORDS]);
static BITMAP_TAKEN: AtomicBool = AtomicBool::new(false);
static FRAMES: Global<Option<FrameAllocator<'static>>> = Global::new(None);
static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);

/// Memory figures printed at boot.
#[derive(Debug, Clone, Copy)]
pub struct Summary {
    /// Bytes of RAM made available to the allocator.
    pub usable: u64,
    /// Bytes still free after boot setup.
    pub free: u64,
    /// Frames used by the kernel's page tables.
    pub page_table_frames: u64,
}

/// The frame allocator's bitmap, and its bitmaps of touched and of
/// reported blocks.
fn take_bitmap() -> (&'static mut [u64], &'static mut [u64], &'static mut [u64]) {
    assert!(
        !BITMAP_TAKEN.swap(true, Ordering::AcqRel),
        "memory already initialized"
    );
    let ptr = BITMAP.with(|b| b.as_mut_ptr());
    let touched = TOUCHED.with(|b| b.as_mut_ptr());
    let reported = REPORTED.with(|b| b.as_mut_ptr());
    // SAFETY: handed out exactly once (checked above) and never accessed
    // through `BITMAP`, `TOUCHED` or `REPORTED` again.
    unsafe {
        (
            core::slice::from_raw_parts_mut(ptr, BITMAP_WORDS),
            core::slice::from_raw_parts_mut(touched, TOUCHED_WORDS),
            core::slice::from_raw_parts_mut(reported, REPORTED_WORDS),
        )
    }
}

/// Most RAM regions the kernel tracks for its direct map.
const MAX_RAM_REGIONS: usize = 16;

/// Sets up physical memory and the kernel's final address space.
pub fn init() -> Summary {
    let mut mem = DirectMap;

    // The bitmap is a zeroed static (all frames in use), so no clearing pass.
    let (bitmap, touched, reported) = take_bitmap();
    let mut frames = FrameAllocator::from_zeroed(bitmap, (MAX_PHYS / FRAME_SIZE) as usize);
    frames.track_touched(touched);
    frames.track_reported(reported);
    let mut ram = [(0u64, 0u64); MAX_RAM_REGIONS];
    let mut ram_count = 0;
    platform::for_each_ram(|start, end| {
        let end = end.min(MAX_PHYS);
        if start < end && ram_count < MAX_RAM_REGIONS {
            frames.add_free_region(start, end);
            ram[ram_count] = (start, end);
            ram_count += 1;
        }
    });
    let (kernel_start, kernel_end) = layout::kernel_phys();
    frames.reserve(kernel_start, kernel_end);
    platform::for_each_reserved(|start, end| frames.reserve(start, end));
    let usable = frames.usable_frames() as u64 * FRAME_SIZE;

    let before = frames.free_frames();
    let root = build_kernel_tables(&mut mem, &mut frames, &ram[..ram_count])
        .unwrap_or_else(|e| panic!("cannot build kernel page tables: {e:?}"));
    let mut alloc = || frames.alloc();
    // SAFETY: the new tables map the kernel image (code, data, stack) at the
    // same virtual addresses and the direct map at the same offset.
    unsafe { cpu::activate(root.root(), &mut alloc) };
    let page_table_frames = (before - frames.free_frames()) as u64;
    KERNEL_ROOT.store(root.root(), Ordering::Release);

    FRAMES.with(|slot| *slot = Some(frames));
    Summary {
        usable,
        free: free_bytes(),
        page_table_frames,
    }
}

fn build_kernel_tables(
    mem: &mut DirectMap,
    frames: &mut FrameAllocator<'static>,
    ram: &[(u64, u64)],
) -> Result<PageTable<Format>, MapError> {
    let mut alloc = || frames.alloc();
    let pt = PageTable::new(mem, &mut alloc)?;

    // Direct map of RAM: the largest pages the CPU supports (fewest table
    // frames and TLB entries), read/write, never executable. Regions are
    // rounded out to whole pages; a page already mapped by a neighbouring
    // region is skipped.
    let rw_nx = PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let page = if cpu::supports_1gib_pages() {
        PageSize::Huge
    } else {
        PageSize::Large
    };
    for &(start, end) in ram {
        let first = align_down(start, page.bytes());
        for phys in (first..align_up(end, page.bytes())).step_by(page.bytes() as usize) {
            match pt.map(mem, &mut alloc, DirectMap::virt(phys), phys, page, rw_nx) {
                Ok(()) | Err(MapError::AlreadyMapped(_)) => {}
                Err(e) => return Err(e),
            }
        }
    }

    // Kernel image with W^X: code RX, read-only data R, data RW (no guard page).
    let guard = layout::stack_guard();
    let sections = [
        (layout::text(), PageFlags::empty()),
        (layout::rodata(), PageFlags::NO_EXECUTE),
        (layout::data(), rw_nx),
    ];
    for ((start, end), flags) in sections {
        for virt in (start..end).step_by(FRAME_SIZE as usize) {
            if virt != guard {
                pt.map(
                    mem,
                    &mut alloc,
                    virt,
                    layout::virt_to_phys(virt),
                    PageSize::Small,
                    flags,
                )?;
            }
        }
    }

    // Devices the kernel keeps using (for example a memory-mapped UART).
    platform::map_devices(&pt, &mut alloc)?;
    Ok(pt)
}

/// The kernel's page tables.
pub fn kernel_tables() -> PageTable<Format> {
    let root = KERNEL_ROOT.load(Ordering::Acquire);
    assert!(root != 0, "memory not initialized");
    PageTable::from_root(root)
}

/// Runs `f` with the frame allocator, or returns `None` before memory setup.
pub fn with_frames<R>(f: impl FnOnce(&mut FrameAllocator<'static>) -> R) -> Option<R> {
    FRAMES.with(|slot| {
        let frames = slot.as_mut()?;
        let done = f(frames);
        #[cfg(feature = "ktest")]
        LEAST_LEFT.fetch_min(left(frames), Ordering::Relaxed);
        Some(done)
    })
}

/// The frames that are free beside those promised to cells
/// ([`Reserve::promised`]), those in a report ([`OUT`]) among them: these
/// come back.
#[cfg(feature = "ktest")]
pub fn left(f: &FrameAllocator<'_>) -> i64 {
    (f.free_frames() as u64 + OUT.load(Ordering::Relaxed)) as i64 - RESERVE.promised() as i64
}

/// The fewest [`left`] as the frame allocator was used, for a test that sets
/// it.
#[cfg(feature = "ktest")]
pub static LEAST_LEFT: AtomicI64 = AtomicI64::new(i64::MAX);

/// How often CPUs waited for the frame allocator (spec `profiling`).
#[cfg(all(feature = "bench-cell", feature = "profile"))]
pub fn contention() -> rhizo_core::sync::Contention {
    FRAMES.contention()
}

/// Bytes currently free in the frame allocator.
pub fn free_bytes() -> u64 {
    with_frames(|f| f.free_frames() as u64 * FRAME_SIZE).unwrap_or(0)
}

/// Frames kept for the kernel heap (design D1 of `add-memory-accounting`):
/// 8 MiB, or an eighth of memory if that is less.
#[cfg(feature = "cells")]
fn reserve_frames(f: &FrameAllocator<'_>) -> usize {
    (f.usable_frames() / 8).min((8 << 20) / FRAME_SIZE as usize)
}

/// Frames set aside for the cells of reserved domains (design D4 of
/// `add-cell-hierarchy`): what their memory limits leave unused. Their
/// meters take what they count out of it first, so only the kernel's
/// caches and cells without a memory limit are kept off it.
#[cfg(feature = "cells")]
pub use rhizo_cell::quota::RESERVE;

/// Frames cells and the kernel's caches may not take: the kernel's
/// reserve, and what is set aside for reserved domains.
#[cfg(feature = "cells")]
pub fn kept_frames(f: &FrameAllocator<'_>) -> u64 {
    reserve_frames(f) as u64 + RESERVE.frames()
}

/// The frames cells share, fixed at boot: all but the kernel's reserve.
#[cfg(feature = "cells")]
pub fn shared_frames() -> u64 {
    with_frames(|f| (f.usable_frames() - reserve_frames(f)) as u64).unwrap_or(0)
}

/// The frames cells may take now.
#[cfg(feature = "cells")]
pub fn free_for_cells() -> u64 {
    with_frames(|f| (f.free_frames() as u64).saturating_sub(kept_frames(f))).unwrap_or(0)
}

/// The frames free for cells from which on no cell can hold more than three
/// times as many: a quarter of all they share, where the host asked that
/// cells without a memory limit leave memory free, else 0 (design D2 of
/// `finite-default-limits`).
#[cfg(feature = "cells")]
static PLENTY: AtomicU64 = AtomicU64::new(0);

/// The free frames, beside what is set aside for reserved domains, from
/// which on an allocation for a cell need ask nothing more, fixed at boot:
/// the kernel's reserve, and above it [`PLENTY`] and [`WATERMARK`]. Until
/// [`leave_free`] sets it, everything is asked.
#[cfg(feature = "cells")]
static ROOMY: AtomicU64 = AtomicU64::new(1 << 62);

/// Turns on or off that cells without a memory limit leave memory free.
#[cfg(feature = "cells")]
pub fn leave_free(on: bool) {
    let plenty = if on { shared_frames().div_ceil(4) } else { 0 };
    PLENTY.store(plenty, Ordering::Relaxed);
    let reserve = with_frames(|f| reserve_frames(f) as u64).unwrap_or(1 << 62);
    ROOMY.store(reserve + plenty.max(WATERMARK), Ordering::Relaxed);
}

/// Whether `count` frames leave so many free that a cell may take them
/// whatever it holds.
#[cfg(feature = "cells")]
#[inline(always)]
fn leaves_plenty(f: &FrameAllocator<'_>, count: u64) -> bool {
    f.free_frames() as u64 >= ROOMY.load(Ordering::Relaxed) + RESERVE.frames() + count
}

/// Whether `count` frames can go to a cell that then holds `holds` (0 for
/// one with a memory limit), asked in full.
#[cfg(feature = "cells")]
#[cold]
#[inline(never)]
fn leaves_enough(f: &FrameAllocator<'_>, count: u64, holds: u64) -> bool {
    let left = (f.free_frames() as u64).checked_sub(kept_frames(f) + count);
    if left.is_some_and(|left| left >= PLENTY.load(Ordering::Relaxed) || holds <= 3 * left) {
        return true;
    }
    let by = left.map_or(Refused::Full, |_| Refused::Rule);
    refuse(by);
    false
}

/// Who refused a cell memory (change `finite-default-limits`, design D6).
#[cfg(feature = "cells")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The rule for cells without a memory limit.
    Rule = 1,
    /// Nothing is left for cells.
    Full = 2,
    /// The cell's own memory limit.
    Limit = 3,
}

/// The last [`Refused`] on each CPU, 0 for none.
#[cfg(feature = "cells")]
static REFUSED: [AtomicU8; MAX_CPUS] = [const { AtomicU8::new(0) }; MAX_CPUS];

/// Notes that a cell was refused memory on this CPU.
#[cfg(feature = "cells")]
pub fn refuse(by: Refused) {
    REFUSED[cpu::index()].store(by as u8, Ordering::Relaxed);
}

/// Who last refused a cell memory on this CPU since the last call.
#[cfg(feature = "cells")]
pub fn refused() -> Option<Refused> {
    match REFUSED[cpu::index()].swap(0, Ordering::Relaxed) {
        0 => None,
        1 => Some(Refused::Rule),
        2 => Some(Refused::Full),
        _ => Some(Refused::Limit),
    }
}

/// [`leaves_enough`] for an allocation, which notes in [`LOW`] that little
/// is left.
#[cfg(feature = "cells")]
#[cold]
#[inline(never)]
fn leaves_enough_noted(f: &FrameAllocator<'_>, count: u64, holds: u64) -> bool {
    if (f.free_frames() as u64) < kept_frames(f) + count + WATERMARK {
        LOW.store(true, Ordering::Relaxed);
    }
    leaves_enough(f, count, holds)
}

/// Whether cells may take `bytes` more (frames or heap) and still leave the
/// kernel its reserve and reserved domains what is set aside for them, a
/// cell without a memory limit then holding `holds` frames (0 for others).
#[cfg(feature = "cells")]
pub fn cell_may_hold(bytes: u64, holds: u64) -> bool {
    let count = bytes.div_ceil(FRAME_SIZE);
    with_frames(|f| leaves_plenty(f, count) || leaves_enough(f, count, holds)).unwrap_or(false)
}

/// The frames free beside those set aside: with none left for cells, what is
/// left of the kernel's reserve.
#[cfg(feature = "ktest")]
pub fn reserve_left() -> u64 {
    with_frames(|f| (f.free_frames() as u64).saturating_sub(RESERVE.frames())).unwrap_or(0)
}

/// The frames that must come free before cells may take `bytes` more, one of
/// them then holding `holds` ([`cell_may_hold`]).
#[cfg(feature = "cells")]
pub fn missing(bytes: u64, holds: u64) -> u64 {
    let left = holds.div_ceil(3).min(PLENTY.load(Ordering::Relaxed));
    let count = bytes.div_ceil(FRAME_SIZE).saturating_add(left);
    with_frames(|f| (kept_frames(f).saturating_add(count)).saturating_sub(f.free_frames() as u64))
        .unwrap_or(0)
}

/// The frames that must come free before `counted` bytes, set aside already,
/// leave the kernel a quarter of its reserve ([`set_aside`]).
#[cfg(feature = "cells")]
pub fn missing_counted(counted: u64) -> u64 {
    let count = counted.div_ceil(FRAME_SIZE);
    with_frames(|f| (count + reserve_frames(f) as u64 / 4).saturating_sub(f.free_frames() as u64))
        .unwrap_or(0)
}

/// The frames that must come free before frames set aside can be taken with
/// a quarter of the kernel's reserve kept ([`alloc_set_aside`]).
#[cfg(feature = "cells")]
pub fn missing_aside() -> u64 {
    with_frames(|f| {
        (reserve_frames(f) as u64 / 4 + RESERVE.promised()).saturating_sub(f.free_frames() as u64)
    })
    .unwrap_or(0)
}

/// Sets `bytes` aside in [`RESERVE`] for a root or a volume, under one hold of
/// the allocator's lock, if cells may take them: no other CPU takes them
/// between the check and what counts them.
#[cfg(feature = "cells")]
pub fn admit(bytes: u64) -> bool {
    let count = bytes.div_ceil(FRAME_SIZE);
    with_frames(|f| {
        let fits = leaves_plenty(f, count) || leaves_enough(f, count, 0);
        if fits {
            RESERVE.hold(count);
        }
        fits
    })
    .unwrap_or(false)
}

/// Frames each CPU holds in [`RESERVE`] for a copy it is making
/// ([`set_aside`]), less those the kernel heap took for it since, with those
/// the limit of a cell has set aside already and has not counted yet: as it
/// is in the reserve ([`Reserve::with_own`]).
#[cfg(feature = "cells")]
static ASIDE: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// Sets `bytes` aside in [`RESERVE`] if cells may take them
/// ([`cell_may_hold`]), under one hold of the allocator's lock, and more that
/// is set aside for a cell already: `own` of what its memory limit leaves,
/// promised to it once all the same ([`Reserve::with_own`]), and `kept` beside
/// that. No other CPU sees them free, until this one takes them for its heap
/// or calls [`release_aside`]. One at a time on a CPU.
///
/// What is set aside already is refused only where it would leave less than a
/// quarter of the kernel's reserve: what a cell holds beyond its count must not
/// end in an allocation of the kernel that cannot fail.
#[cfg(feature = "cells")]
pub fn set_aside(bytes: u64, own: u64, kept: u64, holds: u64) -> bool {
    let (bytes, own) = (bytes.div_ceil(FRAME_SIZE), own.div_ceil(FRAME_SIZE));
    let counted = own + kept.div_ceil(FRAME_SIZE);
    with_frames(|f| {
        let fits = match bytes {
            0 if (f.free_frames() as u64) < counted + reserve_frames(f) as u64 / 4 => {
                BROKEN.fetch_add(1, Ordering::Relaxed);
                false
            }
            0 => true,
            _ => leaves_plenty(f, bytes) || leaves_enough(f, bytes, holds),
        };
        if fits {
            let word = Reserve::with_own(bytes + counted, own);
            RESERVE.add(word);
            let held = ASIDE[cpu::index()].swap(word as u64, Ordering::Relaxed);
            debug_assert_eq!(held, 0, "set aside before");
        }
        fits
    })
    .unwrap_or(false)
}

/// Times what was counted, and so set aside, was refused all the same
/// ([`set_aside`]): the kernel's reserve was short of what cells hold beyond
/// their counts.
#[cfg(feature = "cells")]
pub static BROKEN: AtomicU64 = AtomicU64::new(0);

/// Sets `bytes` aside in [`RESERVE`] for one step of a request: of what
/// cells may take or, with `spare`, by the rule of [`spare`] with four
/// parts. This CPU takes them for its heap or calls [`release_aside`].
#[cfg(feature = "cells")]
pub fn set_aside_step(bytes: u64, spare: bool) -> bool {
    let count = bytes.div_ceil(FRAME_SIZE);
    with_frames(|f| {
        let spared = SPARED.load(Ordering::Relaxed) / FRAME_SIZE;
        let parts = if spare { 4 } else { 1 };
        let kept = (reserve_frames(f) / parts) as u64 + RESERVE.frames() + spared;
        let fits = f.free_frames() as u64 >= kept + count;
        if fits {
            RESERVE.hold(count);
            let held = ASIDE[cpu::index()].swap(count, Ordering::Relaxed);
            debug_assert_eq!(held, 0, "set aside before");
        }
        #[cfg(feature = "ktest")]
        if !fits && spare {
            let has = |a: &AtomicU64| a.load(Ordering::Relaxed) > 0;
            let holders = ASIDE.iter().zip(&TAKEN).filter(|(a, t)| has(a) || has(t));
            HOLDERS.fetch_min(holders.count() as u64, Ordering::Relaxed);
        }
        fits
    })
    .unwrap_or(false)
}

/// The frames a test has on each CPU of those [`set_aside_step`] gave it, by
/// its own count, kept under the allocator's lock.
#[cfg(feature = "ktest")]
pub static TAKEN: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// The fewest CPUs that had frames set aside or [`TAKEN`] as
/// [`set_aside_step`] refused one the kernel's reserve.
#[cfg(feature = "ktest")]
pub static HOLDERS: AtomicU64 = AtomicU64::new(u64::MAX);

/// The copy this CPU [set memory aside](set_aside) for is made, or not:
/// what it did not take goes back.
#[cfg(feature = "cells")]
pub fn release_aside() {
    settle_aside(0);
}

/// [`release_aside`] as a suspended cell goes, in one change with `files`
/// frames set aside for it that go with it: what its snapshot took of its own
/// is its snapshot's from now on.
#[cfg(feature = "cells")]
pub fn settle_aside(files: u64) {
    let held = ASIDE[cpu::index()].swap(0, Ordering::Relaxed);
    RESERVE.add(-((files + held) as i64));
}

/// The limit of the cell counts `frames` of its own part of what this CPU
/// holds from now on ([`rhizo_cell::quota::Meter::charge_own`]).
#[cfg(feature = "cells")]
pub fn own_counted(frames: u64) {
    let aside = &ASIDE[cpu::index()];
    if frames > 0 {
        let word = aside.load(Ordering::Relaxed);
        aside.store(
            word - Reserve::with_own(0, frames) as u64,
            Ordering::Relaxed,
        );
    }
}

/// The memory that held twice what a cell took of its own part is free again:
/// that part is promised to it. The rest stays held.
#[cfg(feature = "cells")]
pub fn own_is_back() {
    let aside = &ASIDE[cpu::index()];
    let (held, own) = Reserve::held_and_own(aside.load(Ordering::Relaxed) as i64);
    if own > 0 {
        aside.store(held, Ordering::Relaxed);
        RESERVE.add(-Reserve::with_own(0, own));
    }
}

/// Runs `op`, which sets memory aside of its own and lets go of it, beside
/// what this CPU holds: that stays set aside, and is the CPU's again after.
#[cfg(feature = "cells")]
pub fn beside<R>(op: impl FnOnce() -> R) -> R {
    let held = ASIDE[cpu::index()].swap(0, Ordering::Relaxed);
    let done = op();
    let left = ASIDE[cpu::index()].swap(held, Ordering::Relaxed);
    debug_assert_eq!(left, 0, "let go of");
    done
}

/// What each CPU held in [`ASIDE`] when a queue asked for its own
/// ([`set_aside_within`]).
#[cfg(feature = "cells")]
static OUTER: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// [`set_aside`] of what `ask` asks for, beside what this CPU may hold
/// already: a copy holds memory for its tables while the queues of its
/// channels grow. What it held stays set aside, and is the CPU's again after
/// [`release_within`], or at once if `ask` is refused.
#[cfg(feature = "cells")]
pub fn set_aside_within(ask: impl FnOnce() -> bool) -> bool {
    let (aside, outer) = (&ASIDE[cpu::index()], &OUTER[cpu::index()]);
    let held = aside.swap(0, Ordering::Relaxed);
    let given = ask();
    match given {
        true => outer.store(held, Ordering::Relaxed),
        false => aside.store(held, Ordering::Relaxed),
    }
    given
}

/// [`release_aside`] of what [`set_aside_within`] gave.
#[cfg(feature = "cells")]
pub fn release_within() {
    release_aside();
    let held = OUTER[cpu::index()].swap(0, Ordering::Relaxed);
    ASIDE[cpu::index()].store(held, Ordering::Relaxed);
}

/// The kernel heap took `count` frames: those set aside for the copy this
/// CPU is making are no longer counted twice, taken and set aside. Called
/// with the allocator's lock held, or once they are taken: until then
/// others see less memory than there is, never more.
#[cfg(feature = "cells")]
pub fn heap_took(count: usize) {
    let aside = &ASIDE[cpu::index()];
    let word = aside.load(Ordering::Relaxed);
    let (held, _) = Reserve::held_and_own(word as i64);
    if held > 0 {
        let taken = held.min(count as u64);
        aside.store(word - taken, Ordering::Relaxed);
        RESERVE.release(taken);
    }
}

/// The most frames the heap was past the kernel's reserve ([`look_past`]).
#[cfg(feature = "ktest")]
static PAST: AtomicU64 = AtomicU64::new(0);

/// Looks how far the heap, which just grew, is past the kernel's reserve: how
/// many of the frames promised to cells are no longer free, but for those a
/// test [took by hand](take_by_hand).
#[cfg(feature = "ktest")]
pub fn look_past(f: &FrameAllocator<'_>) {
    let there = f.free_frames() as u64 + BY_HAND.load(Ordering::Relaxed);
    PAST.fetch_max(RESERVE.promised().saturating_sub(there), Ordering::Relaxed);
}

/// Takes the most the heap was past the kernel's reserve since the last call,
/// and how many frames tests still have [by hand](take_by_hand).
#[cfg(feature = "ktest")]
pub fn take_past() -> (u64, u64) {
    let past = PAST.swap(0, Ordering::Relaxed);
    (past, BY_HAND.load(Ordering::Relaxed))
}

/// Frames that a test has taken by hand of the kernel's reserve and of those
/// promised to cells.
#[cfg(feature = "ktest")]
static BY_HAND: AtomicU64 = AtomicU64::new(0);

/// Takes a frame for a test that leaves the kernel short of memory, whoever
/// it is set aside for, if more than `keep` are free. [`look_past`] then looks
/// for what the kernel takes, not the test. One above the reserve is the
/// test's as any cell's is.
#[cfg(feature = "ktest")]
pub fn take_by_hand(keep: usize) -> Option<u64> {
    with_frames(|f| {
        let frame = (f.free_frames() > keep).then(|| f.alloc()).flatten()?;
        let there = f.free_frames() as u64 + BY_HAND.load(Ordering::Relaxed);
        if there < reserve_frames(f) as u64 + RESERVE.promised() {
            BY_HAND.fetch_add(1, Ordering::Relaxed);
        }
        Some(frame)
    })
    .flatten()
}

/// Gives a frame of [`take_by_hand`] back, the last taken first: those of the
/// reserve and of cells were.
#[cfg(feature = "ktest")]
pub fn give_by_hand(frame: u64) {
    with_frames(|f| {
        f.free_contiguous(frame, 1);
        let taken = BY_HAND.load(Ordering::Relaxed);
        BY_HAND.store(taken.saturating_sub(1), Ordering::Relaxed);
    });
}

/// Allocates one frame kept for as long as the kernel runs or nearly (a
/// published page, design D21 of `add-cell-hierarchy`), keeping the
/// reserve and what is set aside for reserved domains: the highest free
/// one, as the heap's, so frames that stay do not split the free runs low
/// in memory where cells allocate.
#[cfg(feature = "cells")]
pub fn alloc_kept() -> Option<u64> {
    with_frames(|f| {
        if (f.free_frames() as u64) < kept_frames(f) + 1 {
            return None;
        }
        f.alloc_high()
    })
    .flatten()
}

/// Frames free above those cells may not take under which the host parks
/// waiting cells (design D4 of `park-idle-cells`): 4 MiB.
#[cfg(feature = "cells")]
pub const WATERMARK: u64 = 1024;

/// Set when an allocation for cells left fewer than [`WATERMARK`] frames
/// above those they may not take; cleared by whoever finds memory above
/// it again ([`low`]).
#[cfg(feature = "cells")]
pub static LOW: AtomicBool = AtomicBool::new(false);

/// Whether free memory is below the parking watermark now, which
/// [`LOW`] then says.
#[cfg(feature = "cells")]
pub fn low() -> bool {
    let low =
        with_frames(|f| (f.free_frames() as u64) < kept_frames(f) + WATERMARK).unwrap_or(false);
    LOW.store(low, Ordering::Relaxed);
    low
}

/// Allocates `count` contiguous frames for a cell or a cache, keeping the
/// reserve and what is set aside for reserved domains (a reserved cell's
/// meter took these frames out of it before asking).
#[cfg(feature = "cells")]
pub fn alloc_for_cell(count: usize) -> Option<u64> {
    alloc_unlimited(count, 0)
}

/// [`alloc_for_cell`], for a cell without a memory limit that then holds
/// `holds` frames.
#[cfg(feature = "cells")]
#[inline(always)]
pub fn alloc_unlimited(count: usize, holds: u64) -> Option<u64> {
    with_frames(|f| {
        let frames = count as u64;
        if !leaves_plenty(f, frames) && !leaves_enough_noted(f, frames, holds) {
            return None;
        }
        match count {
            1 => f.alloc(),
            _ => f.alloc_large(),
        }
    })
    .flatten()
}

/// A frame for a part of a copy-on-write group (design D4 of
/// `cow-groups`), for a cell without a memory limit that then holds
/// `holds` (0 for others): only while it leaves free memory above the
/// parking watermark, as [`alloc_unlimited`] then allows. Nobody needs the
/// part, so it never drops images nor waits for a report, and never takes
/// from the reserve.
#[cfg(feature = "cells")]
#[inline(always)]
pub fn alloc_spare(holds: u64) -> Option<u64> {
    with_frames(|f| {
        let above = (f.free_frames() as u64).checked_sub(kept_frames(f) + WATERMARK);
        if !leaves_plenty(f, 1) && !above.is_some_and(|a| a > 0 && leaves_enough(f, 1, holds)) {
            return None;
        }
        f.alloc()
    })
    .flatten()
}

/// Allocates `count` contiguous frames set aside for a reserved cell
/// (design D4 of `add-cell-hierarchy`), which leave `aside` under the same
/// lock, so that no other CPU sees them free (design D5 of
/// `count-inherited-memory`). They leave the kernel's reserve as it is, which
/// falls by what the kernel takes; with `keep`, a quarter of it must be left
/// (design D5 of `drop-only-what-serves`). Without, none need be: the kernel
/// heap draws on it for what no meter counts (a cell's output, the kernel's
/// tables, the rounding of each meter to whole frames), and those frames are
/// not the reserved cell's to lose (finding S30 in `docs/security.md`).
#[cfg(feature = "cells")]
pub fn alloc_set_aside(count: usize, aside: &AtomicU64, keep: bool) -> Option<u64> {
    with_frames(|f| {
        // The `count` frames are among those kept. Queues that filled are
        // both taken and kept: they refuse nothing here.
        let promised = RESERVE.promised();
        let (free, reserve) = (f.free_frames() as u64, reserve_frames(f) as u64);
        if free < reserve + promised + WATERMARK {
            LOW.store(true, Ordering::Relaxed);
        }
        if free < promised + if keep { reserve / 4 } else { 0 } {
            return None;
        }
        let phys = match count {
            1 => f.alloc(),
            _ => f.alloc_large(),
        }?;
        aside.fetch_sub(count as u64, Ordering::Relaxed);
        Some(phys)
    })
    .flatten()
}

/// Frames out of the allocator with the balloon device, which is reading a
/// report of them (design D8 of `park-idle-cells`): they come back when it
/// answers, or never if it does not within `balloon::WAIT_NS`, and then
/// leave this count too. It changes under the frames lock, in the same
/// step as the frames leave or come back.
#[cfg(feature = "cells")]
pub static OUT: AtomicU64 = AtomicU64::new(0);

/// Rounds of a report that ended: raised under the frames lock in the same
/// step as a round's blocks come back to the allocator, or are given up.
#[cfg(feature = "cells")]
pub static ROUNDS: AtomicU64 = AtomicU64::new(0);

/// The last try of an allocation or a check of room, after the others
/// were refused (images dropped, closing sockets given way): tries
/// `again`, and while it is refused with frames out with the balloon
/// device, waits for a round of the report to end and tries again, within
/// `balloon::WAIT_NS` in all however many rounds end meanwhile, then a
/// last time, which waits for nothing. A report gives blocks back
/// in rounds, and may take the next round's at once: a waiter is served
/// by the first round that gives it room, not when the whole report is
/// over. Only refusals come here: an allocation that fits reads nothing
/// more. `OUT` and `ROUNDS` are read together under the frames lock
/// before each try, so a round that ends after the read only means one
/// more try.
///
/// The wait ends: the CPU reporting took the blocks out of the allocator
/// and gives them back with nothing in between but the device and the
/// frames lock, which no waiter holds (it waits outside it), and `say` if
/// the device does not answer, on the boot console, which no allocation
/// holds. Waiters take frames for cells and their tables (`KernelFrames`,
/// under `SHARING` or a cell's lock), build a parked cell's tables again
/// (`Host::take`, which takes the scheduler's lock for each try and holds
/// none as it waits), fill the page cache (`KeptFrames`, under its lock),
/// check room for the host (`cell::cells_may_take`, in
/// the host's requests) or grow a cell's captured output ([`spare`], under
/// the cell's lock): the reporting CPU takes none of these locks, between
/// taking the blocks out and giving them back; the kernel heap takes its
/// frames without waiting. A CPU never waits for its own report: it
/// reports at the end of a cell's run (`sched::end`), outside every lock,
/// and allocates nothing until the blocks are back.
#[cfg(feature = "cells")]
#[cold]
#[inline(never)]
pub fn after_report<T>(mut again: impl FnMut() -> Option<T>) -> Option<T> {
    let start = crate::cell::now_ns();
    let mut looks = 0u32;
    loop {
        let (out, rounds) =
            with_frames(|_| (OUT.load(Ordering::Acquire), ROUNDS.load(Ordering::Acquire)))
                .unwrap_or((0, 0));
        if let Some(got) = again() {
            return Some(got);
        }
        if out == 0 {
            return None;
        }
        // Bounded in every case: the time is looked at on every turn.
        loop {
            looks += 1;
            if crate::cell::now_ns().saturating_sub(start) >= crate::balloon::WAIT_NS
                || looks >= 1 << 28
            {
                return again();
            }
            if ROUNDS.load(Ordering::Acquire) != rounds {
                break;
            }
            core::hint::spin_loop();
        }
    }
}

#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests; cells use it from H2")
)]
/// Translates a virtual address in the kernel address space.
pub fn translate(virt: u64) -> Option<Translation> {
    kernel_tables().translate(&DirectMap, virt)
}

#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests; cells use it from H2")
)]
/// Maps a 4 KiB page in the kernel address space.
pub fn map_page(virt: u64, phys: u64, flags: PageFlags) -> Result<(), MapError> {
    let pt = kernel_tables();
    with_frames(|frames| {
        let mut alloc = || frames.alloc();
        pt.map(
            &mut DirectMap,
            &mut alloc,
            virt,
            phys,
            PageSize::Small,
            flags,
        )
    })
    .unwrap_or(Err(MapError::OutOfFrames))
}

#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests; cells use it from H2")
)]
/// Unmaps a page in the kernel address space and returns its frame.
pub fn unmap_page(virt: u64) -> Result<u64, UnmapError> {
    kernel_tables()
        .unmap(&mut DirectMap, &mut CpuTlb, virt)
        .map(|(phys, _)| phys)
}

/// Bytes [`spare`] found and their caller has not yet said it took:
/// added under the frames lock.
#[cfg(feature = "cells")]
static SPARED: AtomicU64 = AtomicU64::new(0);

/// Whether the kernel has `bytes` for what it can do without (what cells
/// print), leaving one part in `parts` of its reserve for allocations that
/// cannot fail, and all that is set aside for reserved domains. If so they
/// count as taken, so that CPUs asking at once never get more together,
/// until the caller, having taken them or not, calls [`spared`].
#[cfg(feature = "cells")]
pub fn spare(bytes: u64, parts: usize) -> bool {
    with_frames(|f| {
        let kept = (reserve_frames(f) / parts) as u64 + RESERVE.frames();
        let bytes = bytes.next_multiple_of(FRAME_SIZE);
        let asked = SPARED.load(Ordering::Relaxed) + bytes;
        let fits = f.free_frames() as u64 >= kept + asked / FRAME_SIZE;
        if fits {
            // Not a store: `spared` subtracts without the lock. What was
            // read may be too much by then, which only refuses.
            SPARED.fetch_add(bytes, Ordering::Relaxed);
        }
        fits
    })
    .unwrap_or(false)
}

/// [`spare`], once more where only what others were promised and have not
/// taken yet is in the way: they take it, or not, in the time of one copy,
/// so that is waited for, `limit` ns at most in all. `None`: refused, with
/// nothing to wait for or past the limit.
///
/// The wait ends: who was promised the bytes calls [`spared`] after taking
/// the heap's lock and the frames', which no waiter holds.
#[cfg(feature = "cells")]
#[cold]
#[inline(never)]
pub fn after_promises(bytes: u64, parts: usize, limit: u64) -> Option<()> {
    let start = crate::cell::now_ns();
    let mut looks = 0u32;
    loop {
        let promised = SPARED.load(Ordering::Acquire);
        if spare(bytes, parts) {
            return Some(());
        }
        let alone = with_frames(|f| {
            let kept = (reserve_frames(f) / parts) as u64 + RESERVE.frames();
            f.free_frames() as u64 >= kept + bytes.div_ceil(FRAME_SIZE)
        });
        if alone != Some(true) {
            return None;
        }
        // Bounded in every case: the time is looked at on every turn.
        loop {
            looks += 1;
            if crate::cell::now_ns().saturating_sub(start) >= limit || looks >= 1 << 28 {
                return None;
            }
            if SPARED.load(Ordering::Acquire) != promised {
                break;
            }
            core::hint::spin_loop();
        }
    }
}

/// The `bytes` [`spare`] found are taken from the free frames now, or not
/// needed. (Whoever sees them gone from [`SPARED`] under the frames lock
/// sees the frames gone too: they were taken under that lock before.)
#[cfg(feature = "cells")]
pub fn spared(bytes: u64) {
    SPARED.fetch_sub(bytes.next_multiple_of(FRAME_SIZE), Ordering::Release);
}
