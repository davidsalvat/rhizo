//! Executables kept loaded (change `add-image-cache`): the page tables
//! of each loaded image, copied for every cell spawned from it.

use super::*;

/// Executables kept loaded (design D3 of `add-image-cache`).
const KEPT_IMAGES: usize = 4;

/// Executables loaded once and copied by every later spawn of them (spec
/// `cells`, design D1 of `add-image-cache`): each a hierarchy holding only
/// its segments, never run, whose tables and pages are only read once it is
/// here. Its frames are the kernel's, taken like a cell's (never from the
/// reserve) and given back before any cell is refused memory (D4), but
/// for those [`spare`] keeps.
static IMAGES: Global<Images<KEPT_IMAGES>> = Global::new(Images::new());

/// Whether the image kept at `root` may go: not while cells map more of it
/// than its end would free (design D1 of `keep-mapped-images`). They would
/// go on holding those pages, which would no longer be public: a cell of it
/// that changes domain would then need a copy of them.
fn spare(root: u64) -> bool {
    frees(root).is_ok()
}

/// The frames the end of the image kept at `root` would free, or, if it is
/// not [`spare`], those that cells map beyond them.
fn frees(root: u64) -> Result<u64, u64> {
    let pt = PageTable::<Format>::from_root(root);
    // One lock for the whole walk, which counts every page.
    let (shared, own) =
        SHARED.with(|refs| pt.shared_and_own(&DirectMap, |phys, size| refs.is_shared(phys, size)));
    match shared > own {
        true => Err((shared - own) / FRAME_SIZE),
        false => Ok(own / FRAME_SIZE),
    }
}

/// What a drop would have freed when one was last refused (design D3 of
/// `drop-only-what-serves`): at most `most` frames then, and one more for
/// each reference dropped since `at` (`Refs::dropped`), until that reaches
/// `until`, when an image cells mapped may have become [`spare`], or until
/// something is loaded ([`look_again`]). A cell that waits for memory has none
/// looked for before `due`, unless it lacks no more than `most`.
struct Looked {
    most: u64,
    at: u64,
    until: u64,
    due: u64,
}

/// Taken with [`IMAGES`] or [`PAGES`] held, or neither.
static LOOKED: Global<Looked> = Global::new(Looked {
    most: 0,
    at: 0,
    until: 0,
    due: 0,
});

/// The least time between two looks in vain for cells that wait (design D5 of
/// `drop-only-what-serves`): others may load programs all the time.
const WAIT_NS: u64 = 1_000_000_000;

/// Looks in vain for cells that wait (tests).
#[cfg(feature = "ktest")]
pub(super) static IN_VAIN: AtomicU64 = AtomicU64::new(0);

/// Something was loaded that a drop may free.
pub(super) fn look_again() {
    LOOKED.with(|l| l.until = 0);
}

/// Drops of what is kept loaded as much as frees `missing` frames, and
/// nothing if all of it would not: file pages no cell maps first, each
/// filled again by one copy, then the [`spare`] images, the least recently
/// used first. Returns whether it dropped something. `waits`: for a cell that
/// waits for memory and tries again.
///
/// Measured and dropped under one hold of both locks, so two CPUs never
/// count on the same frames; another may take those freed, and the caller
/// looks again.
#[cold]
#[inline(never)]
fn give_way(missing: u64, waits: bool) -> bool {
    IMAGES.with(|images| {
        let dropped = SHARED.with(|refs| refs.dropped);
        let refused = LOOKED.with(|l| {
            dropped < l.until && missing > l.most.saturating_add(dropped - l.at)
                || waits && missing > l.most && now_ns() < l.due
        });
        if missing == 0 || refused {
            return false;
        }
        PAGES.with(|pages| {
            let frames = &mut ImageFrames::default();
            let unused = pages.unused(missing, frames);
            let (mut all, mut least) = (unused, u64::MAX);
            for root in images.roots().take_while(|_| unused < missing) {
                match frees(root) {
                    Ok(own) => all += own,
                    Err(surplus) => least = least.min(surplus),
                }
            }
            if all < missing {
                // An image with a surplus of `n` frames is not spare before
                // `n / 2` references went.
                let until = dropped.saturating_add(least.div_ceil(2));
                LOOKED.with(|l| {
                    *l = Looked {
                        most: all,
                        at: dropped,
                        until,
                        due: if waits { now_ns() + WAIT_NS } else { l.due },
                    }
                });
                #[cfg(feature = "ktest")]
                IN_VAIN.fetch_add(u64::from(waits), Ordering::Relaxed);
                return false;
            }
            let given = pages.give(missing, frames);
            drop_spare(images, missing.saturating_sub(given));
            true
        })
    })
}

/// Drops [`spare`] images, the least recently used first, until that freed
/// `missing` frames. Those after are not looked at.
fn drop_spare(images: &mut Images<KEPT_IMAGES>, missing: u64) {
    let mut given = 0;
    images.take_spare(
        |root| {
            let own = match given < missing {
                true => frees(root).ok(),
                false => None,
            };
            given += own.unwrap_or(0);
            own.is_some()
        },
        |root| {
            space::destroy(
                PageTable::<Format>::from_root(root),
                &mut DirectMap,
                &mut ImageFrames::default(),
            );
        },
    );
}

/// Drops every [`spare`] image kept loaded and every file page kept that no
/// cell maps: for tests and benchmarks.
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub fn drop_images() {
    IMAGES.with(|images| drop_spare(images, u64::MAX));
    PAGES.with(|pages| pages.trim(&mut ImageFrames::default()));
}

/// `take`, refused before, again: with the idle pages of the kernel's heap
/// (design D6 of `drop-only-what-serves`), then each time what is kept loaded
/// gives way by what is still `missing` (D2). Tried once more when nothing
/// gives way: another CPU may have freed frames while this one waited for the
/// locks. `waits` as for [`give_way`].
pub(super) fn giving_way<T>(
    waits: bool,
    missing: impl Fn() -> u64,
    mut take: impl FnMut() -> Option<T>,
) -> Option<T> {
    if let Some(taken) = crate::heap::trimmed_for(&mut take) {
        return Some(taken);
    }
    while give_way(missing(), waits) {
        if let Some(taken) = take() {
            return Some(taken);
        }
    }
    take()
}

/// [`giving_way`], waiting for the blocks under a balloon report too
/// ([`memory::after_report`]).
pub(super) fn or_giving_way<T>(
    missing: impl Fn() -> u64,
    take: impl Fn() -> Option<T>,
) -> Option<T> {
    memory::after_report(|| giving_way(false, &missing, &take))
}

/// Whether CPU 1 gets a frame from [`KernelFrames`] when its first try
/// finds none and this CPU, which holds the lock of what is kept loaded as
/// one that drops it does, frees `spare` before CPU 1 can look for more.
/// Called with no frame free but `spare`, and nothing left to drop.
#[cfg(feature = "ktest")]
pub fn takes_what_another_cpu_drops(spare: u64) -> bool {
    fn take(_: u64) -> u64 {
        KernelFrames.alloc().unwrap_or(0)
    }
    IMAGES.with(|_| {
        memory::LOW.store(false, Ordering::Relaxed);
        crate::smp::post(1, take, 0);
        // Set by the try that finds none, with the allocator's lock held.
        while !memory::LOW.load(Ordering::Relaxed) {
            core::hint::spin_loop();
        }
        KernelFrames.free(spare, PageSize::Small);
    });
    let taken = crate::smp::join(1);
    if taken != 0 {
        KernelFrames.free(taken, PageSize::Small);
    }
    taken != 0
}

/// The executables kept loaded, in order of use, the most recent last.
#[cfg(feature = "ktest")]
pub fn kept_images() -> Vec<rhizo_cell::images::Key> {
    IMAGES.with(|images| images.keys().collect())
}

/// The read-only pages of the executables kept loaded, sorted: frames of
/// public objects, which copies into other domains share (design D21 of
/// `add-cell-hierarchy`). Gathered on demand, by the rare operations that
/// need them.
pub(super) fn image_frames() -> Vec<u64> {
    let mut frames = Vec::new();
    IMAGES.with(|images| {
        for root in images.roots() {
            PageTable::<Format>::from_root(root).for_each_lower_leaf(
                &DirectMap,
                &mut |_, phys, _, flags| {
                    if !flags.is_writable() && !flags.contains(PageFlags::COPY_ON_WRITE) {
                        frames.push(phys);
                    }
                },
            );
        }
    });
    frames.sort_unstable();
    frames
}

/// Sets memory aside for a copy a cell is about to make, dropping what is
/// kept loaded if that serves it ([`memory::set_aside`]).
pub(super) fn set_aside(bytes: u64, counted: u64, holds: u64) -> bool {
    memory::set_aside(bytes, counted, holds) || set_aside_giving_way(bytes, counted, holds)
}

#[cold]
#[inline(never)]
fn set_aside_giving_way(bytes: u64, counted: u64, holds: u64) -> bool {
    let missing = || match bytes {
        0 => memory::missing_counted(counted),
        _ => memory::missing(bytes, holds),
    };
    let take = || memory::set_aside(bytes, counted, holds).then_some(());
    or_giving_way(missing, take).is_some()
}

/// Sets memory aside for a root or a volume, dropping what is kept loaded if
/// that serves it ([`memory::admit`]).
pub(super) fn admit(bytes: u64) -> bool {
    memory::admit(bytes) || {
        let take = || memory::admit(bytes).then_some(());
        or_giving_way(|| memory::missing(bytes, 0), take).is_some()
    }
}

/// Whether cells may take `bytes` more, dropping what is kept loaded if
/// that serves it (design D4 of `add-image-cache`). Not inlined:
/// its callers keep the shape they had before the wait for a report.
#[inline(never)]
pub(crate) fn cells_may_take(bytes: u64) -> bool {
    cell_may_hold(bytes, 0)
}

/// [`cells_may_take`], for a cell without a memory limit that would then
/// hold `holds` frames (design D2 of `finite-default-limits`).
#[inline(never)]
pub(crate) fn cell_may_hold(bytes: u64, holds: u64) -> bool {
    memory::cell_may_hold(bytes, holds) || {
        let fits = || memory::cell_may_hold(bytes, holds).then_some(());
        or_giving_way(|| memory::missing(bytes, holds), fits).is_some()
    }
}

/// [`cell_may_hold`] for a parked cell that waits and tries again: it does not
/// wait for a report, and looks for what may go in vain once in [`WAIT_NS`],
/// whichever cells wait.
pub(super) fn waiting_cell_may_hold(bytes: u64, holds: u64) -> bool {
    let fits = || memory::cell_may_hold(bytes, holds).then_some(());
    fits().is_some() || giving_way(true, || memory::missing(bytes, holds), fits).is_some()
}

/// A space of its own holding the segments of the executable `data`, parsed
/// as `image` (design D2 of `add-image-cache`): a copy of the space kept
/// for it, loaded first if it is not kept yet. `used` counts what is its own.
pub(super) fn image_space(
    data: &'static [u8],
    image: &Image,
    used: &Meter,
) -> Result<PageTable<Format>, ElfError> {
    let key = (data.as_ptr() as u64, data.len() as u64);
    if let Some(pt) = IMAGES.with(|images| copy_image(images, key, image, used)) {
        return Ok(pt);
    }
    // Loaded outside the lock: loading may drop the images kept.
    let loaded = rhizo_cell::load::<Format>(image, &mut DirectMap, &mut KernelFrames)?;
    sync_code(&loaded, image);
    IMAGES
        .with(|images| {
            if images.get(key).is_some() {
                // Another CPU loaded it meanwhile.
                space::destroy(loaded, &mut DirectMap, &mut ImageFrames::default());
            } else if let Some(old) = images.insert(key, loaded.root(), spare) {
                space::destroy(
                    PageTable::<Format>::from_root(old),
                    &mut DirectMap,
                    &mut ImageFrames::default(),
                );
            }
            look_again();
            copy_image(images, key, image, used)
        })
        .ok_or(ElfError::OutOfMemory)
}

/// A copy of the space kept for `key`: its read-only pages shared, its
/// tables and writable pages the copy's own. Short of frames for that, the
/// kept space itself, taken out, with every other [`spare`] image dropped:
/// a spawn never needs more memory than a load. `None` if `key` is not kept.
fn copy_image(
    images: &mut Images<KEPT_IMAGES>,
    key: images::Key,
    image: &Image,
    used: &Meter,
) -> Option<PageTable<Format>> {
    let kept = PageTable::<Format>::from_root(images.get(key)?);
    let mut frames = ImageFrames::default();
    if let Ok(copy) = kept.clone_lower_half(&mut DirectMap, &mut frames, image.span()) {
        used.set_used(frames.taken);
        return Some(copy);
    }
    images.remove(key);
    drop_spare(images, u64::MAX);
    Some(kept)
}

/// The frames of [`KernelFrames`] for work under the [`IMAGES`] lock or the
/// scheduler's: an allocation that fails does not try to drop images, nor
/// waits for any.
#[derive(Debug, Default)]
pub(super) struct ImageFrames {
    /// Frames taken.
    taken: u64,
    /// What is set aside may come from the kernel's own reserve, as at
    /// [`KernelFrames`]' last try.
    last: bool,
}

impl ImageFrames {
    pub(super) fn new(last: bool) -> Self {
        Self { taken: 0, last }
    }
}

impl Frames for ImageFrames {
    fn alloc(&mut self) -> Option<u64> {
        let _p = cost::scope(Part::Frames);
        self.taken += 1;
        memory::alloc_for_cell(1)
    }

    fn alloc_large(&mut self) -> Option<u64> {
        let _p = cost::scope(Part::Frames);
        self.taken += LARGE_PAGE_SIZE / FRAME_SIZE;
        let take = || memory::alloc_for_cell((LARGE_PAGE_SIZE / FRAME_SIZE) as usize);
        take().or_else(|| crate::heap::trimmed_for(take))
    }

    fn alloc_unlimited(&mut self, size: PageSize, holds: u64) -> Option<u64> {
        let _p = cost::scope(Part::Frames);
        memory::alloc_unlimited((size.bytes() / FRAME_SIZE) as usize, holds)
    }

    fn alloc_set_aside(&mut self, size: PageSize, aside: &AtomicU64) -> Option<u64> {
        let _p = cost::scope(Part::Frames);
        memory::alloc_set_aside((size.bytes() / FRAME_SIZE) as usize, aside, !self.last)
    }

    fn free(&mut self, phys: u64, size: PageSize) {
        KernelFrames.free(phys, size);
    }

    fn share(&mut self, phys: u64, size: PageSize) {
        KernelFrames.share(phys, size);
    }

    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        KernelFrames.is_shared(phys, size)
    }

    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        KernelFrames.is_shared_run(phys, count)
    }

    fn try_share(&mut self, phys: u64, size: PageSize) -> bool {
        KernelFrames.try_share(phys, size)
    }
}

/// Makes the executable pages just written through the direct map visible to
/// instruction fetch (needed on AArch64; nothing to do on x86_64). Once per
/// loaded image: its copies share these pages, never written again (design
/// D5 of `add-image-cache`).
fn sync_code(pt: &PageTable<Format>, image: &Image) {
    for s in image.segments().filter(|s| s.flags.is_executable()) {
        let first = s.vaddr & !(FRAME_SIZE - 1);
        for page in (first..s.vaddr + s.mem_size).step_by(FRAME_SIZE as usize) {
            if let Some(t) = pt.translate(&DirectMap, page) {
                user::sync_code(DirectMap::virt(t.phys), FRAME_SIZE);
            }
        }
    }
}
