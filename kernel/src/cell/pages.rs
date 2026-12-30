//! The page cache: the pages of files the host published, one frame each
//! for every mapping in any domain (design D21 of `add-cell-hierarchy`).

use super::*;

/// Published pages of files (spec `cells`, file pages shared between
/// cells): one read-only frame for every mapping of the same bytes. Its
/// frames are taken and given back like those of [`IMAGES`].
pub(super) static PAGES: Global<PageCache> = Global::new(PageCache::new());

/// The frames of mapped file pages: a published page's from [`PAGES`], or a
/// copy from the cell's frames, counted in its memory quota like anonymous
/// memory (design D1 of `count-kept-file-pages`).
pub(super) struct KernelPages;

impl<A: Frames> FilePages<DirectMap, A> for KernelPages {
    fn frame(&mut self, page: &rhizo_fs::Page, mem: &mut DirectMap, frames: &mut A) -> Option<u64> {
        if page.is_public()
            && let Some(phys) = PAGES.with(|pages| {
                let (phys, written) = pages.share(page, mem, &mut KeptFrames)?;
                if written {
                    ready(phys);
                }
                Some(phys)
            })
        {
            return Some(phys);
        }
        let phys = own_copy(page, mem, frames)?;
        if page.key().is_some() {
            <Self as FilePages<DirectMap, A>>::code(self, phys);
        }
        Some(phys)
    }

    fn code(&mut self, phys: u64) {
        user::sync_code(DirectMap::virt(phys), FRAME_SIZE);
    }
}

/// Makes frame `phys`, just filled for the page cache, visible to
/// instruction fetch and marks it kept; called with [`PAGES`] held.
fn ready(phys: u64) {
    user::sync_code(DirectMap::virt(phys), FRAME_SIZE);
    super::frames::keep(phys);
    look_again();
}

/// Publishes the files of `fs` (design D21 of `add-cell-hierarchy`): makes
/// them public, then fills and pins a public frame for every page of their
/// executables and libraries (ELF files, mapped by the loader and by
/// `ld.so`), so that a map of one by any domain hits. Returns the pages
/// pinned, for [`withdraw_pages`]. Without memory for a page, now or after
/// it gave way, a later map fills it (design D1 of
/// `count-kept-file-pages`).
pub fn publish_files(fs: &mut Fs) -> Vec<rhizo_fs::Page> {
    fs.publish();
    let mut pinned = Vec::new();
    for (ino, size) in fs.files() {
        let elf = fs
            .page(ino, 0)
            .is_ok_and(|p| p.bytes().starts_with(b"\x7fELF"));
        for index in (0..size.div_ceil(FRAME_SIZE)).filter(|_| elf) {
            let Ok(page) = fs.page(ino, index) else {
                continue;
            };
            let published = PAGES.with(|pages| {
                let published = pages.publish(&page, &mut DirectMap, &mut KeptFrames);
                if let Some(Some((phys, true))) = published {
                    ready(phys);
                }
                published.is_some()
            });
            // Otherwise a hole.
            if published {
                pinned.push(page);
            }
        }
    }
    pinned
}

/// The frames of published pages: those of [`ImageFrames`], taken from the
/// top of memory ([`memory::alloc_kept`]): never from the kernel's reserve
/// nor from what is set aside.
struct KeptFrames;

impl Frames for KeptFrames {
    fn alloc(&mut self) -> Option<u64> {
        memory::alloc_kept().or_else(|| memory::after_report(memory::alloc_kept))
    }

    fn alloc_large(&mut self) -> Option<u64> {
        None // a published page is one frame
    }

    fn free(&mut self, phys: u64, size: PageSize) {
        ImageFrames::default().free(phys, size);
    }

    fn share(&mut self, phys: u64, size: PageSize) {
        ImageFrames::default().share(phys, size);
    }

    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        ImageFrames::default().is_shared(phys, size)
    }

    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        ImageFrames::default().is_shared_run(phys, count)
    }

    fn try_share(&mut self, phys: u64, size: PageSize) -> bool {
        ImageFrames::default().try_share(phys, size)
    }
}

/// Ends the publication of `pages` ([`publish_files`]): each goes once
/// nothing maps it and no other publication pins it.
pub fn withdraw_pages(pages: &[rhizo_fs::Page]) {
    PAGES.with(|cache| pages.iter().for_each(|page| cache.withdraw(page)));
}

/// Who needs a [`frame_list`]: what memory it may come from beside what is free
/// and the kernel's reserve down to a quarter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Needs {
    /// A cell with a memory limit asked: nothing else.
    Limited,
    /// The host or another cell asked: what is kept loaded.
    Open,
    /// A cell that did not ask and would end without it: that too, and then
    /// the rest of the reserve.
    Unasked,
}

/// Every frame `each` calls for, in rising order, as a list asked for whole
/// before it is filled (design D7 of `drop-only-what-serves`). `None` without
/// room for it.
pub(super) fn frame_list(whose: Needs, each: impl Fn(&mut dyn FnMut(u64))) -> Option<Vec<u64>> {
    let mut frames = Vec::new();
    loop {
        let (mut n, room) = (0, frames.capacity());
        each(&mut |phys| {
            n += 1;
            if n <= room {
                frames.push(phys);
            }
        });
        if n <= room {
            frames.sort_unstable();
            return Some(frames);
        }
        // Counted now; once more if another CPU loads a program meanwhile.
        frames = memory::beside(|| {
            let bytes = (n * size_of::<u64>()) as u64;
            let asked = hold_past_limit(bytes);
            let aside = asked.or_else(|| (whose != Needs::Limited).then(|| hold(bytes))?);
            if aside.is_none() && whose != Needs::Unasked {
                return None;
            }
            let mut list = Vec::new();
            list.try_reserve_exact(n).ok().map(|()| list)
        })?;
    }
}

/// Tells whether a frame is of a public object, which every domain may
/// share (design D21 of `add-cell-hierarchy`): one of `frames`, a published
/// page of a file, or a read-only page of an executable the kernel keeps
/// loaded, those of `frames` in rising order. With `None`, any frame.
pub(super) fn public_frames(frames: Option<Vec<u64>>) -> impl FnMut(u64) -> bool + use<> {
    move |phys| match &frames {
        Some(frames) => frames.binary_search(&phys).is_ok() || PAGES.with(|p| p.holds(phys)),
        None => true,
    }
}

/// [`PageCache::settle`] on the kernel's.
#[cfg(feature = "ktest")]
pub fn settle_pages() -> usize {
    PAGES.with(PageCache::settle)
}

/// File pages kept now.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn kept_pages() -> usize {
    PAGES.with(|pages| pages.len())
}
