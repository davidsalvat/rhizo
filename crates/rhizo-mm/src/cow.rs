//! Copy-on-write that shares page tables as well as pages (design D2 of
//! `add-fork`).
//!
//! Invariant, kept by every operation here: an entry that points at a frame
//! with more than one reference (a table, or a page) forbids writes: a table
//! entry through its table-level permission, a leaf with the copy-on-write
//! mark. Forking therefore only has to mark the parent's top-level entries,
//! and a write fault copies only what it must, on the path to the page.

use crate::FRAME_SIZE;
use crate::paging::{EntryFormat, MapError, PageFlags, PageSize, PageTable};
use core::sync::atomic::{AtomicU64, Ordering};
use rhizo_hal::{PhysicalMemory, Tlb};

mod park;
pub use park::Parked;

/// Where a cell's frames come from and go back to, with reference counts so
/// a frame (a page or a page table) can belong to several cells.
pub trait Frames {
    /// One 4 KiB frame (contents undefined), with one reference.
    fn alloc(&mut self) -> Option<u64>;
    /// 512 contiguous frames aligned to 2 MiB (contents undefined), with one
    /// reference.
    fn alloc_large(&mut self) -> Option<u64>;
    /// A page of `size` for a cell without a memory limit, which then holds
    /// `holds` frames: refused also where such cells must leave memory free
    /// (design D2 of `finite-default-limits`), which only the kernel's own
    /// frames know.
    #[inline(always)]
    fn alloc_unlimited(&mut self, size: PageSize, holds: u64) -> Option<u64> {
        let _ = holds;
        match size {
            PageSize::Small => self.alloc(),
            _ => self.alloc_large(),
        }
    }
    /// Told that a cell's own memory limit refused it a page.
    fn over_limit(&mut self) {}
    /// [`alloc`](Self::alloc) or [`alloc_large`](Self::alloc_large) for a
    /// cell whose memory limit set the frames aside in `aside`, which they
    /// leave as they are taken: an allocator several CPUs use does both in
    /// one step, so that no other takes them for free (design D5 of
    /// `count-inherited-memory`). One that keeps a reserve of its own may
    /// serve them from it, since they are the cell's whatever the kernel
    /// itself took meanwhile (design D4 of `add-cell-hierarchy`).
    fn alloc_set_aside(&mut self, size: PageSize, aside: &AtomicU64) -> Option<u64> {
        let phys = match size {
            PageSize::Small => self.alloc(),
            _ => self.alloc_large(),
        }?;
        aside.fetch_sub(size.bytes() / FRAME_SIZE, Ordering::Relaxed);
        Some(phys)
    }
    /// Drops one reference to a page obtained from `alloc` (`Small`) or
    /// `alloc_large` (`Large`); the page is freed with the last one.
    fn free(&mut self, phys: u64, size: PageSize);
    /// [`free`](Self::free) of each of the `count` 4 KiB pages in a row from
    /// `phys`, at once where these frames can. At most a page table's.
    fn free_run(&mut self, phys: u64, count: u64) {
        for i in 0..count {
            self.free(phys + i * FRAME_SIZE, PageSize::Small);
        }
    }
    /// Adds a reference to the page or table at `phys`.
    fn share(&mut self, phys: u64, size: PageSize);
    /// Whether the page or table at `phys` has more than one reference, or,
    /// for a 2 MiB page, one of its 4 KiB frames has (see
    /// [`split`](Self::split)).
    fn is_shared(&self, phys: u64, size: PageSize) -> bool;
    /// Whether any of the `count` 4 KiB frames from `phys` (at most a 2 MiB
    /// page's, in one 2 MiB page) has more than one reference, as
    /// [`is_shared`](Self::is_shared) of each would say, or the 2 MiB page
    /// holding them is held as a whole by anyone: one query in place of
    /// `count` (design D1 of `smaller-diffs`). Also if some of them are
    /// [kept](Self::keep) for nobody and others not, which cannot be one
    /// page. No default: a wrapper must ask what it wraps.
    fn is_shared_run(&self, phys: u64, count: u64) -> bool;
    /// Turns the caller's reference to the shared 2 MiB page at `phys` into
    /// one to each of its 4 KiB frames. From then on each frame goes back
    /// with the last reference to it, as one of its own or to the whole
    /// page. Returns `false`, changing nothing, where these frames cannot
    /// (the default).
    fn split(&mut self, phys: u64) -> bool {
        let _ = phys;
        false
    }
    /// Adds a reference to the page at `phys` if its count can take one
    /// more; returns whether it did. Counts are bounded: a caller that a
    /// cell can make share one page without end uses this, and gives the
    /// cell a copy when it fails (finding S14 of `docs/security.md`).
    fn try_share(&mut self, phys: u64, size: PageSize) -> bool {
        self.share(phys, size);
        true
    }
    /// [`free`](Self::free), telling `back` how many frames that freed, or
    /// `None` if the reference was not counted for whoever these frames are
    /// for: one to a page [kept](Self::is_kept) for nobody. An allocator
    /// several CPUs use calls `back` in the step that frees them, which may
    /// then set them aside before any other takes them.
    fn release(&mut self, phys: u64, size: PageSize, back: impl FnOnce(Option<u64>)) {
        let last = !self.is_shared(phys, size);
        self.free(phys, size);
        back(Some(if last { size.bytes() / FRAME_SIZE } else { 0 }));
    }
    /// [`free_run`](Self::free_run), telling `back` how many of the
    /// references given back were counted, and how many frames those freed,
    /// as [`release`](Self::release) does.
    fn release_run(&mut self, phys: u64, count: u64, back: impl FnOnce(u64, u64)) {
        let (mut counted, mut freed) = (0, 0);
        for i in 0..count {
            self.release(phys + i * FRAME_SIZE, PageSize::Small, |f| {
                counted += u64::from(f.is_some());
                freed += f.unwrap_or(0);
            });
        }
        back(counted, freed);
    }
    /// Whether the page or table at `phys` is one the kernel keeps for
    /// itself, which no cell that maps it is charged for (a page of its
    /// page cache, or one it was told to [`keep`](Self::keep)).
    fn is_kept(&self, phys: u64) -> bool {
        let _ = phys;
        false
    }
    /// Keeps the page or table at `phys` for nobody until it is freed: from
    /// now on its references count for no cell (design D3 of
    /// `count-inherited-memory`). A part of a 2 MiB page that another holds
    /// whole keeps all of it, so that a whole page is kept or not as one.
    fn keep(&mut self, phys: u64, size: PageSize) {
        let _ = (phys, size);
    }
    /// A page for a copy of the shared page or table at `of`, or of a part
    /// of it, that takes its place for whoever these frames are for. The
    /// caller then gives `of` back with [`free_copied`](Self::free_copied),
    /// or the copy with [`undo_copy`](Self::undo_copy).
    #[inline(always)]
    fn alloc_copy(&mut self, of: u64, size: PageSize) -> Option<u64> {
        let _ = of;
        match size {
            PageSize::Small => self.alloc(),
            _ => self.alloc_large(),
        }
    }
    /// Whether a 2 MiB page may be copied into 512 frames of
    /// [`alloc_copy`](Self::alloc_copy) once that gave no 2 MiB block.
    fn copies_parts(&self) -> bool {
        true
    }
    /// [`free`](Self::free) of the page or table at `phys`, which a copy
    /// from [`alloc_copy`](Self::alloc_copy) replaced.
    #[inline(always)]
    fn free_copied(&mut self, phys: u64, size: PageSize) {
        self.free(phys, size);
    }
    /// A 4 KiB page for a copy of the shared part at `of` that a group
    /// copies beside the part written (design D4 of `cow-groups`): as
    /// [`alloc_copy`](Self::alloc_copy) (the default), but an implementor
    /// may refuse it where a write's own copy would still be served, for
    /// the group is never needed. Given back as a copy is.
    #[inline(always)]
    fn alloc_spare(&mut self, of: u64) -> Option<u64> {
        self.alloc_copy(of, PageSize::Small)
    }
    /// Gives back a 4 KiB `copy` of `of` that replaced nothing.
    fn undo_copy(&mut self, of: u64, copy: u64) {
        let _ = of;
        self.free(copy, PageSize::Small);
    }
    /// A page table that takes the place of the 2 MiB page at `page`, to
    /// map it by its 4 KiB frames: counted as part of the page where a 2
    /// MiB page counts its table already (a family's), else as a frame
    /// of its own. A table still splitting a page goes back as any other,
    /// with [`free`](Self::free) (`promote`, a teardown); one that splits
    /// none any more, with [`free_table`](Self::free_table). The default
    /// is [`alloc_copy`](Self::alloc_copy), through the implementor's own:
    /// a wrapper that does not override it counts the table as its copies,
    /// never as what it wraps would.
    fn alloc_table(&mut self, page: u64) -> Option<u64> {
        self.alloc_copy(page, PageSize::Small)
    }
    /// Gives back a table from [`alloc_table`](Self::alloc_table) that
    /// split `page` and no longer does. The default is
    /// [`undo_copy`](Self::undo_copy), as above.
    fn free_table(&mut self, page: u64, table: u64) {
        self.undo_copy(page, table);
    }
    /// Counts the page at `phys`, whose reference the caller takes over
    /// from a holder these frames never counted (a snapshot giving a frame
    /// back to the cell it was taken from, change `incremental-suspend`),
    /// against their quota; `false`, counting nothing, past it. Frames that
    /// are not metered take any.
    fn adopt(&mut self, phys: u64, size: PageSize) -> bool {
        let _ = (phys, size);
        true
    }
    /// Undoes an [`adopt`](Self::adopt) that counted the page at `phys`:
    /// its holder has it back.
    fn unadopt(&mut self, phys: u64, size: PageSize) {
        // One more reference and its free give back the count.
        self.share(phys, size);
        self.free(phys, size);
    }
    /// The frames counted against a quota and the quota's limit, in
    /// frames, when these frames are metered; `None` otherwise.
    fn metered(&self) -> Option<(u64, u64)> {
        None
    }
    /// Counts `bytes` of kernel memory held for whoever these frames are
    /// for (file data and names, thread and socket records, socket queues)
    /// against its quota; `false`, counting nothing, past it. Frames that
    /// are not metered take any.
    fn charge(&mut self, bytes: u64) -> bool {
        let _ = bytes;
        true
    }
    /// [`charge`](Self::charge) of `bytes` for which `own` frames of what the
    /// quota leaves are held. Returns how many are no longer held as those,
    /// but counted; `None`, counting nothing, past the quota.
    fn charge_own(&mut self, bytes: u64, own: u64) -> Option<u64> {
        let _ = own;
        self.charge(bytes).then_some(0)
    }
    /// Gives back `bytes` counted by [`charge`](Self::charge).
    fn credit(&mut self, bytes: u64) {
        let _ = bytes;
    }
    /// [`charge`](Self::charge) of `bytes`, or [`credit`](Self::credit) if
    /// negative, `queues` of them for queues, which take them only as they
    /// fill.
    fn recount(&mut self, bytes: i64, queues: i64) -> bool {
        let _ = queues;
        if bytes >= 0 {
            return self.charge(bytes as u64);
        }
        self.credit(bytes.unsigned_abs());
        true
    }

    /// Whether whoever these frames are for counts file data that others may
    /// count too (design D7 of `count-inherited-memory`).
    fn shares_files(&self) -> bool {
        false
    }
    /// Told that they gave up `blocks` of file data others still hold.
    fn gave_up_files(&mut self, blocks: u64) {
        let _ = blocks;
    }
    /// Takes the frame set aside for their own copy of a block of it, until
    /// [`end_file_copy`](Self::end_file_copy); if there is none, whether to
    /// look again, at the block too.
    fn start_file_copy(&mut self) -> Result<(), bool> {
        Err(false)
    }
    /// That copy is made, or was not. Before
    /// [`gave_up_files`](Self::gave_up_files).
    fn end_file_copy(&mut self, made: bool) {
        let _ = made;
    }

    /// Counts `frames` more copied of what whoever these frames are for
    /// shares; returns all it copied (0 if they are not metered).
    fn copied(&mut self, frames: u64) -> u64 {
        let _ = frames;
        0
    }
}

const ENTRIES: u64 = 512;
/// First address past the lower (user) half.
const LOWER_HALF_END: u64 = 0x0000_8000_0000_0000;

fn index(virt: u64, level: u32) -> u64 {
    (virt >> (12 + 9 * level)) & (ENTRIES - 1)
}

/// Calls `f` with what `entry`, of a table of `level`, leads to: its page, or
/// its table and all below it ([`PageTable::for_each_held`]). `shared`: what
/// leads to the entry is.
#[inline(always)]
fn held<F: EntryFormat, A: Frames>(
    mem: &impl PhysicalMemory,
    frames: &mut A,
    f: &mut impl FnMut(&mut A, u64, PageSize, bool),
    entry: u64,
    level: u32,
    shared: bool,
) {
    if !F::is_valid(entry) {
        return;
    }
    let leaf = F::is_leaf(entry, level);
    let size = match leaf {
        true => leaf_size(level),
        false => PageSize::Small,
    };
    let next = F::address(entry) & !(size.bytes() - 1);
    let shared = shared || frames.is_shared(next, size);
    f(frames, next, size, shared);
    if !leaf {
        held_below::<F, A>(mem, frames, f, (next, level - 1, ENTRIES), shared);
    }
}

/// [`held`] of the first `entries` entries of `table`.
fn held_below<F: EntryFormat, A: Frames>(
    mem: &impl PhysicalMemory,
    frames: &mut A,
    f: &mut impl FnMut(&mut A, u64, PageSize, bool),
    (table, level, entries): (u64, u32, u64),
    shared: bool,
) {
    for i in 0..entries {
        held::<F, A>(mem, frames, f, mem.read_u64(table + i * 8), level, shared);
    }
}

impl<F: EntryFormat> PageTable<F> {
    /// Forks the user half: a new hierarchy whose root shares every lower
    /// table of this one (and copies the upper half's entries, as x86_64
    /// cells need). Allocates only the new root. Writes that this hierarchy
    /// could make before are now refused until resolved by
    /// [`resolve_write`](Self::resolve_write): the caller flushes its TLB.
    #[inline(always)] // a cell's fork is this, whoever else calls it
    pub fn fork_lower_half(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Result<Self, MapError> {
        let child = frames.alloc().ok_or(MapError::OutOfFrames)?;
        // The whole root in one page copy (the kernel's), then the user
        // half's tables made shared in both: a loop over every entry,
        // copying each, cost a fork thousands of instructions.
        mem.copy(self.root(), child, ENTRIES * 8);
        // Most entries are empty: four at a time.
        for quad in 0..ENTRIES / 8 {
            let at = |j: u64| (quad * 4 + j) * 8;
            let entries = [0, 1, 2, 3].map(|j| mem.read_u64(self.root() + at(j)));
            if entries.iter().fold(0, |any, e| any | e) == 0 {
                continue;
            }
            for (j, entry) in (0..).zip(entries) {
                if F::is_valid(entry) {
                    frames.share(F::address(entry), PageSize::Small);
                    let shared = F::with_table_writable(entry, false);
                    mem.write_u64(self.root() + at(j), shared);
                    mem.write_u64(child + at(j), shared);
                }
            }
        }
        Ok(Self::from_root(child))
    }

    /// Copies the pages of the user half within `span` (it must hold every
    /// page there is) into a new hierarchy with tables of its own (design
    /// D2 of `add-image-cache`): every read-only page is shared (one more
    /// reference), every writable or copy-on-write page is copied into a
    /// private frame. Only the table entries that cover `span` are read.
    /// This hierarchy is only read, so it may be cloned while others clone
    /// it too; the copy changes its own tables without affecting anyone. On
    /// failure every frame taken is returned.
    pub fn clone_lower_half(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        span: core::ops::Range<u64>,
    ) -> Result<Self, MapError> {
        #[allow(clippy::too_many_arguments)]
        fn walk<F: EntryFormat>(
            mem: &mut impl PhysicalMemory,
            frames: &mut impl Frames,
            from: u64,
            to: u64,
            level: u32,
            base: u64,
            entries: u64,
            span: &core::ops::Range<u64>,
        ) -> Result<(), MapError> {
            let size = 1u64 << (12 + 9 * level);
            let first = span.start.saturating_sub(base) / size;
            let last = span.end.saturating_sub(base).div_ceil(size).min(entries);
            for i in first..last {
                let entry = mem.read_u64(from + i * 8);
                if !F::is_valid(entry) {
                    continue;
                }
                if !F::is_leaf(entry, level) {
                    let table = frames.alloc().ok_or(MapError::OutOfFrames)?;
                    mem.zero_frame(table);
                    // Linked before it is filled, so a failure below frees it.
                    mem.write_u64(
                        to + i * 8,
                        F::with_table_writable(F::with_address(entry, table), true),
                    );
                    let at = base + i * size;
                    walk::<F>(
                        mem,
                        frames,
                        F::address(entry),
                        table,
                        level - 1,
                        at,
                        ENTRIES,
                        span,
                    )?;
                    continue;
                }
                let bytes = leaf_bytes::<F>(entry, level);
                let page = F::address(entry) & !(bytes - 1);
                let flags = F::flags(entry);
                if flags.is_writable() || flags.contains(PageFlags::COPY_ON_WRITE) {
                    let copy = match bytes {
                        FRAME_SIZE => frames.alloc(),
                        crate::LARGE_PAGE_SIZE => frames.alloc_large(),
                        _ => None,
                    }
                    .ok_or(MapError::OutOfFrames)?;
                    mem.copy(page, copy, bytes);
                    let private = F::with_cow(F::with_leaf_writable(entry, true), false);
                    mem.write_u64(to + i * 8, F::with_address(private, copy));
                } else {
                    frames.share(page, leaf_size(level));
                    mem.write_u64(to + i * 8, entry);
                }
            }
            Ok(())
        }
        let root = frames.alloc().ok_or(MapError::OutOfFrames)?;
        mem.zero_frame(root);
        let copy = Self::from_root(root);
        if let Err(e) = walk::<F>(mem, frames, self.root(), root, 3, 0, ENTRIES / 2, &span) {
            copy.destroy_lower_half(mem, frames);
            return Err(e);
        }
        Ok(copy)
    }

    /// Copies the user half into a new hierarchy that shares nothing with
    /// this one but the pages `keep` names (design D21 of
    /// `add-cell-hierarchy`: a copy into another domain shares only public
    /// objects) that this hierarchy cannot write in place (read-only, or
    /// behind a table that forbids writes), copy-on-write if their entry is
    /// writable. Every other page,
    /// copy-on-write, writable or read-only, is
    /// copied into a frame of its own whose entry keeps every permission
    /// and mark (a copy-on-write mark left on it is resolved by the next
    /// write without a copy); a 2 MiB page with no 2 MiB block free is
    /// copied as 4 KiB pages. The tables are the copy's own, and the upper
    /// half's entries are copied as [`fork_lower_half`] copies them. In this
    /// hierarchy a page the copy shares is marked copy-on-write too, and
    /// nothing else changes: the caller keeps others from walking or
    /// changing its tables where they are shared, and flushes nothing (a
    /// table above such a page forbade writes already). On failure every
    /// frame taken is returned; marks may stay, which the next write to
    /// their page resolves in place.
    ///
    /// [`fork_lower_half`]: Self::fork_lower_half
    pub fn copy_lower_half(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        keep: &mut impl FnMut(u64) -> bool,
    ) -> Result<Self, MapError> {
        /// `writable`: no table above `from` forbids writes.
        #[allow(clippy::too_many_arguments)]
        fn walk<F: EntryFormat>(
            mem: &mut impl PhysicalMemory,
            frames: &mut impl Frames,
            keep: &mut impl FnMut(u64) -> bool,
            from: u64,
            to: u64,
            level: u32,
            entries: u64,
            writable: bool,
        ) -> Result<(), MapError> {
            for i in 0..entries {
                let entry = mem.read_u64(from + i * 8);
                if !F::is_valid(entry) {
                    continue;
                }
                if !F::is_leaf(entry, level) {
                    let table = frames.alloc().ok_or(MapError::OutOfFrames)?;
                    mem.zero_frame(table);
                    // Linked before it is filled, so a failure below frees it.
                    mem.write_u64(
                        to + i * 8,
                        F::with_table_writable(F::with_address(entry, table), true),
                    );
                    walk::<F>(
                        mem,
                        frames,
                        keep,
                        F::address(entry),
                        table,
                        level - 1,
                        ENTRIES,
                        writable && F::table_writable(entry),
                    )?;
                    continue;
                }
                let bytes = leaf_bytes::<F>(entry, level);
                let page = F::address(entry) & !(bytes - 1);
                // A page this hierarchy writes in place is its own alone:
                // copied, whatever `keep` says.
                let own = writable && F::flags(entry).is_writable();
                if !own && keep(page) {
                    // Shared, so writable in place in neither (invariant).
                    frames.share(page, leaf_size(level));
                    let shared = lend::<F>(mem, from + i * 8, entry);
                    mem.write_u64(to + i * 8, shared);
                    continue;
                }
                let copy = match bytes {
                    FRAME_SIZE => frames.alloc(),
                    crate::LARGE_PAGE_SIZE => frames.alloc_large(),
                    _ => return Err(MapError::OutOfFrames), // cells map no 1 GiB page
                };
                let new = match copy {
                    Some(copy) => {
                        mem.copy(page, copy, bytes);
                        F::with_address(entry, copy)
                    }
                    None if bytes == crate::LARGE_PAGE_SIZE => F::table(
                        copy_as_small_pages::<F, _>(mem, frames, page, entry, false)?,
                    ),
                    None => return Err(MapError::OutOfFrames),
                };
                mem.write_u64(to + i * 8, new);
            }
            Ok(())
        }
        let root = frames.alloc().ok_or(MapError::OutOfFrames)?;
        mem.zero_frame(root);
        let copy = Self::from_root(root);
        copy.share_upper_half(mem, self);
        if let Err(e) = walk::<F>(mem, frames, keep, self.root(), root, 3, ENTRIES / 2, true) {
            copy.destroy_lower_half(mem, frames);
            return Err(e);
        }
        Ok(copy)
    }

    /// The page of `size` mapped at `virt` with one more reference, for a
    /// holder that maps it copy-on-write, as this hierarchy does from now on;
    /// `None` if there is no such page or its count can take no more. For a
    /// hierarchy that runs no more, whose tables the caller keeps others off:
    /// nothing is flushed.
    pub fn share_page(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        virt: u64,
        size: PageSize,
    ) -> Option<u64> {
        let (slot, entry, level) = self.leaf_slot(mem, virt)?;
        let page = F::address(entry) & !(size.bytes() - 1);
        if leaf_size(level) != size || !frames.try_share(page, size) {
            return None;
        }
        lend::<F>(mem, slot, entry);
        Some(page)
    }

    /// What [`copy_lower_half`](Self::copy_lower_half) with the same `keep`
    /// takes: whether another hierarchy may reach what it copies, the most
    /// frames, and how many of them are the tables that its 2 MiB pages need
    /// only if they are copied into 4 KiB pages. Only read.
    pub fn copy_needs(
        &self,
        mem: &impl PhysicalMemory,
        frames: &impl Frames,
        keep: &mut impl FnMut(u64) -> bool,
    ) -> (bool, u64, u64) {
        /// `writable`: as in `copy_lower_half`.
        #[allow(clippy::too_many_arguments)]
        fn walk<F: EntryFormat>(
            mem: &impl PhysicalMemory,
            frames: &impl Frames,
            keep: &mut impl FnMut(u64) -> bool,
            needs: &mut (bool, u64, u64),
            table: u64,
            level: u32,
            entries: u64,
            writable: bool,
        ) {
            for i in 0..entries {
                let entry = mem.read_u64(table + i * 8);
                if !F::is_valid(entry) {
                    continue;
                }
                let next = F::address(entry) & !(leaf_bytes::<F>(entry, level) - 1);
                if !F::is_leaf(entry, level) {
                    needs.0 |= frames.is_shared(next, PageSize::Small);
                    needs.1 += 1;
                    let writable = writable && F::table_writable(entry);
                    walk::<F>(mem, frames, keep, needs, next, level - 1, ENTRIES, writable);
                    continue;
                }
                let own = writable && F::flags(entry).is_writable();
                if own || !keep(next) {
                    let size = leaf_size(level);
                    needs.0 |= frames.is_shared(next, size);
                    let table = u64::from(size != PageSize::Small);
                    needs.1 += size.bytes() / FRAME_SIZE + table;
                    needs.2 += table;
                }
            }
        }
        let mut needs = (false, 1, 0);
        walk::<F>(
            mem,
            frames,
            keep,
            &mut needs,
            self.root(),
            3,
            ENTRIES / 2,
            true,
        );
        needs
    }

    /// Whether another hierarchy may still reach a page of this one's user
    /// half: a table below the root, or a page `skip` does not name, with
    /// more than one reference (copy-on-write invariant: what an entry
    /// shares is shared everywhere below it). Only read.
    pub fn shares(
        &self,
        mem: &impl PhysicalMemory,
        frames: &impl Frames,
        skip: &mut impl FnMut(u64) -> bool,
    ) -> bool {
        fn walk<F: EntryFormat>(
            mem: &impl PhysicalMemory,
            frames: &impl Frames,
            skip: &mut impl FnMut(u64) -> bool,
            table: u64,
            level: u32,
            entries: u64,
        ) -> bool {
            (0..entries).any(|i| {
                let entry = mem.read_u64(table + i * 8);
                if !F::is_valid(entry) {
                    return false;
                }
                let next = F::address(entry) & !(leaf_bytes::<F>(entry, level) - 1);
                if F::is_leaf(entry, level) {
                    return frames.is_shared(next, leaf_size(level)) && !skip(next);
                }
                frames.is_shared(next, PageSize::Small)
                    || walk::<F>(mem, frames, skip, next, level - 1, ENTRIES)
            })
        }
        walk::<F>(mem, frames, skip, self.root(), 3, ENTRIES / 2)
    }

    /// Calls `f` with the root and every table and page of the user half,
    /// their sizes, and whether another hierarchy may reach them: they, or
    /// a table on the way to them, have another reference.
    pub fn for_each_held<A: Frames>(
        &self,
        mem: &impl PhysicalMemory,
        frames: &mut A,
        f: &mut impl FnMut(&mut A, u64, PageSize, bool),
    ) {
        f(frames, self.root(), PageSize::Small, false);
        held_below::<F, A>(mem, frames, f, (self.root(), 3, ENTRIES / 2), false);
    }

    /// Bytes of the user half's pages that another hierarchy maps too, as
    /// `is_shared` tells of each, and bytes that destroying it would free:
    /// its other pages and its tables, which it must not share (design D1
    /// of `keep-mapped-images`).
    pub fn shared_and_own(
        &self,
        mem: &impl PhysicalMemory,
        mut is_shared: impl FnMut(u64, PageSize) -> bool,
    ) -> (u64, u64) {
        let (mut shared, mut own) = (0, self.lower_half_tables(mem) as u64 * FRAME_SIZE);
        self.for_each_lower_leaf(mem, &mut |_, phys, size, _| match is_shared(phys, size) {
            true => shared += size.bytes(),
            false => own += size.bytes(),
        });
        (shared, own)
    }

    /// Makes the tables on the way to `virt` private to this hierarchy and
    /// writable, down to the level above the leaf (or above the first empty
    /// entry). Called before changing a mapping, so the change is not seen
    /// by a hierarchy sharing these tables. A table replaced by a copy is
    /// flushed through `tlb`, on failure too: a CPU may keep walking the
    /// old one, now another hierarchy's alone.
    pub fn unshare_path(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        tlb: &mut impl Tlb,
        virt: u64,
    ) -> Result<(), MapError> {
        let flush = || tlb.flush_page(virt & !(FRAME_SIZE - 1));
        self.walk_private(mem, frames, virt, flush).map(|_| ())
    }

    /// Keeps the 2 MiB page around `virt` split for as long as the table
    /// splitting it lives: no copy maps it whole again. For a page whose
    /// 4 KiB parts must stay apart (part of it in a wipe range, change
    /// `wiped-parts-stay-split`). Does nothing to a page that is whole, or
    /// that was never split.
    pub fn keep_split(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        tlb: &mut impl Tlb,
        virt: u64,
    ) -> Result<(), MapError> {
        if self.counting_slot(mem, virt).is_none() {
            return Ok(());
        }
        self.unshare_path(mem, frames, tlb, virt)?;
        if let Some(slot) = self.counting_slot(mem, virt) {
            // Bits the CPU ignores: nothing to flush.
            mem.write_u64(slot, with_copies(mem.read_u64(slot), COPIES_FULL));
        }
        Ok(())
    }

    /// Makes the 2 MiB page around `virt`, if there is one, 512 pages of 4
    /// KiB (design D6 of `add-bun-workload`), so that part of it can be
    /// changed or unmapped. Nothing else changes: each part has the page's
    /// frame, permissions and marks, and a page another hierarchy holds
    /// stays whole there. It stays split, whatever is written in it.
    /// `OutOfFrames`, with every mapping as it was, without a frame for the
    /// table ([`Frames::alloc_table`]), which is asked for before any entry
    /// changes.
    ///
    /// The large entry goes break-before-make, with one flush through `tlb`:
    /// until it returns no CPU finds the page, and afterwards none holds a
    /// translation of the whole of it.
    pub fn split_page(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        tlb: &mut impl Tlb,
        virt: u64,
    ) -> Result<(), MapError> {
        if !matches!(
            self.leaf_or_hole(mem, false, virt),
            Ok((PageSize::Large, _))
        ) {
            return Ok(());
        }
        let base = virt & !(crate::LARGE_PAGE_SIZE - 1);
        let flush = || tlb.flush_page(base);
        let Some((slot, ..)) = self.walk_private(mem, frames, base, flush)? else {
            return Ok(());
        };
        let entry = mem.read_u64(slot);
        let page = F::address(entry) & !(crate::LARGE_PAGE_SIZE - 1);
        let table = frames.alloc_table(page).ok_or(MapError::OutOfFrames)?;
        if !frames.split(page) {
            frames.free_table(page, table);
            return Err(MapError::OutOfFrames);
        }
        let mut flags = F::flags(entry);
        if F::is_clean(entry) {
            flags = flags | PageFlags::CLEAN;
        }
        if F::is_kept(entry) {
            flags = flags | PageFlags::KEPT;
        }
        let leaf = F::leaf(page, PageSize::Small, flags);
        let leaf = F::with_cow(leaf, flags.contains(PageFlags::COPY_ON_WRITE));
        let leaf = leaf | entry & (F::FILE | F::ZERO);
        // The address is the entry's low bits from bit 12: the next part's
        // entry is the word plus 4 KiB.
        for i in 0..ENTRIES {
            mem.write_u64(table + i * 8, leaf + i * FRAME_SIZE);
        }
        mem.write_u64(slot, 0);
        tlb.flush_page(base);
        mem.write_u64(slot, with_copies(F::table(table), COPIES_FULL));
        Ok(())
    }

    /// Makes the part of `virt..end` in the page `virt` lies in read as zero
    /// (design D8 of `add-bun-workload`; both are multiples of 4 KiB) and
    /// returns where that part ends; `None`, with nothing changed, where there
    /// is no page or a file's ([`is_file`](Self::is_file)).
    ///
    /// A page marked zero ([`mark_zeros`](Self::mark_zeros)) is not read.
    /// A page that takes writes is this hierarchy's alone, with no mark: the
    /// part is zeroed in it, entry and frame as they are. Any other is read
    /// first, and left as it is if the part reads zero: nothing is copied,
    /// split or taken for it. Else a 2 MiB page the part does not cover is
    /// split, and the page keeps its permissions and loses its clean and kept
    /// marks; a write-or-execute page is writing afterwards. Alone, it keeps
    /// its frame. Held by others too, a new one takes its
    /// place, break-before-make and flushed through `tlb`; a 2 MiB page is
    /// split if there is no whole one to take. `OutOfFrames`: the page reads
    /// as it did.
    pub fn zero_page(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        tlb: &mut impl Tlb,
        virt: u64,
        end: u64,
    ) -> Result<Option<u64>, MapError> {
        let Some((_, entry, level)) = self.leaf_slot(mem, virt) else {
            return Ok(None);
        };
        if entry & F::FILE != 0 {
            return Ok(None);
        }
        let size = leaf_size(level);
        let base = virt & !(size.bytes() - 1);
        let old = F::address(entry) & !(size.bytes() - 1);
        let to = end.min(base + size.bytes());
        if entry & F::ZERO != 0 {
            return Ok(Some(to));
        }
        let mut parts = (virt..to).step_by(FRAME_SIZE as usize);
        let now = self.translate(mem, virt);
        if now.is_some_and(|t| t.flags.is_writable()) {
            parts.for_each(|at| mem.zero_frame(old + (at - base)));
            return Ok(Some(to));
        }
        let Some(first) = parts.find(|at| !mem.is_zero_frame(old + (at - base))) else {
            return Ok(Some(to));
        };
        if to - virt != size.bytes() {
            self.split_page(mem, frames, tlb, virt)?;
            return self.zero_page(mem, frames, tlb, first, end);
        }
        let flush = || tlb.flush_page(base);
        let Some((slot, ..)) = self.walk_private(mem, frames, virt, flush)? else {
            return Ok(None);
        };
        let entry = mem.read_u64(slot);
        let flags = F::flags(entry);
        let wx = flags.contains(PageFlags::WRITE_OR_EXEC);
        let mut kept = PageFlags::USER;
        // A copy-on-write page and a clean one are writable for the cell.
        if flags.is_writable()
            || flags.contains(PageFlags::COPY_ON_WRITE)
            || F::is_clean(entry)
            || wx
        {
            kept = kept | PageFlags::WRITABLE;
        }
        if flags.contains(PageFlags::NO_EXECUTE) || wx {
            kept = kept | PageFlags::NO_EXECUTE;
        }
        if wx {
            kept = kept | PageFlags::WRITE_OR_EXEC;
        }
        if !frames.is_shared(old, size) {
            for at in (first..to).step_by(FRAME_SIZE as usize) {
                mem.zero_frame(old + (at - base));
            }
            mem.write_u64(slot, F::leaf(old, size, kept));
            if wx && flags.is_executable() {
                tlb.flush_page(base);
            }
            return Ok(Some(to));
        }
        let Some(new) = frames.alloc_copy(old, size) else {
            if size == PageSize::Small {
                return Err(MapError::OutOfFrames);
            }
            self.split_page(mem, frames, tlb, virt)?;
            return self.zero_page(mem, frames, tlb, first, end);
        };
        for at in (0..size.bytes()).step_by(FRAME_SIZE as usize) {
            mem.zero_frame(new + at);
        }
        mem.write_u64(slot, 0);
        tlb.flush_page(base);
        mem.write_u64(slot, F::leaf(new, size, kept));
        frames.free_copied(old, size);
        Ok(Some(to))
    }

    /// One step of marking the pages of anonymous memory that hold only
    /// zeros ([`EntryFormat::ZERO`], change `mark-zero-pages`), from `from`
    /// on: reads 2 MiB of pages at most, and returns where the next step
    /// starts, `None` after the last page (or with no bit for the mark). A
    /// writable page marked is copy-on-write from then on.
    ///
    /// For a hierarchy that runs no more. Its tables may be shared: a page
    /// it maps then takes no write anywhere (invariant), and nobody but a
    /// table's only holder changes an entry of it, except to make it
    /// copy-on-write as this does. One such change lost to another loses a
    /// mark, or an accessed bit, never the page nor the refusal of writes.
    pub fn mark_zeros(&self, mem: &mut impl PhysicalMemory, from: u64) -> Option<u64> {
        if F::ZERO == 0 {
            return None;
        }
        let (mut at, mut left) = (from, ENTRIES);
        while at < LOWER_HALF_END {
            if left == 0 {
                return Some(at);
            }
            let Some((slot, entry, level)) = self.leaf_slot(mem, at) else {
                at = self.hole_end(mem, at)?;
                left -= 1;
                continue;
            };
            let size = leaf_size(level).bytes();
            let base = at & !(size - 1);
            let flags = F::flags(entry);
            let writes = flags.is_writable()
                || flags.contains(PageFlags::COPY_ON_WRITE)
                || F::is_clean(entry);
            let skip = !writes
                || size > crate::LARGE_PAGE_SIZE
                || flags.contains(PageFlags::WRITE_OR_EXEC)
                || entry & (F::FILE | F::ZERO) != 0;
            if skip {
                left -= 1;
            } else {
                let count = size / FRAME_SIZE;
                if count > left {
                    return Some(base); // the next step reads it
                }
                left -= count;
                let page = F::address(entry) & !(size - 1);
                if (0..count).all(|i| mem.is_zero_frame(page + i * FRAME_SIZE)) {
                    mem.write_u64(slot, copy_on_write::<F>(entry) | F::ZERO);
                }
            }
            at = base + size;
        }
        None
    }

    /// The slot of the entry for the last-level table on the way to `virt`,
    /// an address of the user half, if there is one and it still counts
    /// the copies made in it.
    ///
    /// A count of 0 needs nothing: that table split no page, and one with 0
    /// is never made a 2 MiB page again. Whatever splits a page must
    /// therefore start its count at 1, as [`split_large`] does; started at
    /// 0, the table would be passed over here, and joined later if its
    /// count ever moved.
    fn counting_slot(&self, mem: &impl PhysicalMemory, virt: u64) -> Option<u64> {
        let mut table = self.root();
        for level in (1..=3).rev() {
            let slot = table + index(virt, level) * 8;
            let entry = mem.read_u64(slot);
            if !F::is_valid(entry) || F::is_leaf(entry, level) {
                return None;
            }
            if level == 1 {
                return (!matches!(copies_in(entry), 0 | COPIES_FULL)).then_some(slot);
            }
            table = F::address(entry);
        }
        None
    }

    /// Makes every table of the user half private to this hierarchy and
    /// writable, as writes everywhere would, without copying a page (design
    /// D1 of `add-shared-snapshots`): afterwards a page another hierarchy
    /// can reach counts that reference itself, and is copy-on-write (or
    /// read-only) everywhere, so it can be shared once more safely.
    pub fn unshare_tables(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Result<(), MapError> {
        fn walk<F: EntryFormat>(
            mem: &mut impl PhysicalMemory,
            frames: &mut impl Frames,
            table: u64,
            level: u32,
            entries: u64,
        ) -> Result<(), MapError> {
            // Most entries are empty: four at a time.
            for at in (table..table + entries * 8).step_by(32) {
                let four = [0, 8, 16, 24].map(|off| mem.read_u64(at + off));
                if four[0] | four[1] | four[2] | four[3] == 0 {
                    continue;
                }
                for (slot, entry) in (at..).step_by(8).zip(four) {
                    if !F::is_valid(entry) || F::is_leaf(entry, level) {
                        continue;
                    }
                    let next = private_table::<F>(mem, frames, slot, entry, level)?;
                    // A table of the last level holds only pages.
                    if level > 1 {
                        walk::<F>(mem, frames, next, level - 1, ENTRIES)?;
                    }
                }
            }
            Ok(())
        }
        walk::<F>(mem, frames, self.root(), 3, ENTRIES / 2)
    }

    /// Resolves a write to `virt` refused only because of sharing: copies the
    /// shared tables on the path and the page if it still has other
    /// references, or makes it writable again if not. Returns `false` if the
    /// write is refused for a real reason (no page, or a read-only one). The
    /// caller flushes the TLB entry for `virt` when the write is resolved;
    /// otherwise it was flushed through `tlb`, as a table on the path may
    /// have been replaced. A write-or-execute page that is running is
    /// refused here: [`resolve_write_wx`] changes it.
    ///
    /// A copied page replaces the old one break-before-make: the entry is
    /// cleared and flushed through `tlb` before it points at the copy, so
    /// no CPU running the same tables holds both (AArch64 requires it when
    /// the output address changes; design D7 of `add-parallel-threads`).
    ///
    /// [`resolve_write_wx`]: Self::resolve_write_wx
    pub fn resolve_write(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        tlb: &mut impl Tlb,
        virt: u64,
    ) -> Result<bool, MapError> {
        self.resolve_write_as::<false>(mem, frames, tlb, virt)
    }

    /// [`resolve_write`](Self::resolve_write), and a write-or-execute page
    /// that is running may be written too (change `node-jit`): it becomes
    /// writing, writable and no longer executable, copied first if its frame
    /// is still shared. Off the copy-on-write fault path, whose code stays
    /// as it was.
    pub fn resolve_write_wx(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        tlb: &mut impl Tlb,
        virt: u64,
    ) -> Result<bool, MapError> {
        self.resolve_write_as::<true>(mem, frames, tlb, virt)
    }

    #[inline(always)]
    fn resolve_write_as<const WX: bool>(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        tlb: &mut impl Tlb,
        virt: u64,
    ) -> Result<bool, MapError> {
        let done = self.resolve_walked::<WX>(mem, frames, tlb, virt);
        if done != Ok(true) {
            tlb.flush_page(virt & !(FRAME_SIZE - 1));
        }
        done
    }

    /// [`resolve_write_as`](Self::resolve_write_as) without the flush of a
    /// write not resolved.
    #[inline(always)]
    fn resolve_walked<const WX: bool>(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        tlb: &mut impl Tlb,
        virt: u64,
    ) -> Result<bool, MapError> {
        let Some((slot, level, above)) = self.walk_private(mem, frames, virt, || ())? else {
            return Ok(false);
        };
        let entry = mem.read_u64(slot);
        let flags = F::flags(entry);
        if flags.is_writable() {
            return Ok(true); // already resolved (a stale TLB entry faulted)
        }
        let wx = WX && flags.contains(PageFlags::WRITE_OR_EXEC);
        // A clean page is writable: its first write since a tracked save
        // (change `diff-save`, design D1) makes it so in place, or copies
        // it if its frame is shared, and it is no longer clean. A clean
        // write-or-execute page is left to `resolve_write_wx`, as a running
        // one is, so it is never made writable while executable.
        let clean = F::is_clean(entry) && !flags.contains(PageFlags::WRITE_OR_EXEC);
        if !flags.contains(PageFlags::COPY_ON_WRITE) && !wx && !clean {
            return Ok(false);
        }
        let size = leaf_size(level);
        // The size of a small page is a constant here, which `is_shared` is
        // inlined with: a clean page's first write is little more than this.
        let (page, shared) = if level == 0 {
            let page = F::address(entry);
            (page, frames.is_shared(page, PageSize::Small))
        } else {
            let page = F::address(entry) & !(size.bytes() - 1);
            (page, frames.is_shared(page, size))
        };
        let mut writable = F::with_clean(
            F::with_cow(F::with_leaf_writable(entry, true), false),
            false,
        );
        if wx {
            writable = F::with_leaf_executable(writable, false);
        }
        if shared {
            if size == PageSize::Large
                && split_large::<F>(mem, frames, tlb, slot, entry, writable, virt)?
            {
                return Ok(true);
            }
            // The copies made in a split page's table are counted in its
            // entry; past `PROMOTE` the page is copied whole (design D5).
            let copies = match size {
                PageSize::Small => copies_in(mem.read_u64(above)),
                _ => 0,
            };
            if copies > 0 {
                let promoted = copies + 1 == PROMOTE
                    && promote::<F>(mem, frames, tlb, above, slot & !(FRAME_SIZE - 1), virt);
                if promoted {
                    return Ok(true);
                }
                let next = match copies + 1 >= PROMOTE {
                    true => COPIES_FULL,
                    false => copies + 1,
                };
                mem.write_u64(above, with_copies(mem.read_u64(above), next));
            }
            let new = match frames.alloc_copy(page, size) {
                Some(copy) => {
                    mem.copy(page, copy, size.bytes());
                    F::with_address(writable, copy)
                }
                None if size == PageSize::Large && frames.copies_parts() => F::table(
                    copy_as_small_pages::<F, _>(mem, frames, page, writable, true)?,
                ),
                None => return Err(MapError::OutOfFrames),
            };
            mem.write_u64(slot, 0);
            tlb.flush_page(virt & !(size.bytes() - 1));
            mem.write_u64(slot, new);
            frames.free_copied(page, size);
            // From a split page's second write on, its group too (design
            // D1 of `cow-groups`), once the part written is mapped.
            if copies > 0 {
                copy_group::<F>(mem, frames, tlb, slot & !(FRAME_SIZE - 1), virt);
            }
        } else if size == PageSize::Small
            || !(F::is_clean(entry) // `split_clean` leaves write-or-execute pages
                && split_clean::<F>(mem, frames, tlb, slot, writable, virt))
        {
            mem.write_u64(slot, writable);
        }
        Ok(true)
    }

    /// Resolves an instruction fetch from `virt` refused because its page is
    /// a write-or-execute page that is writing (change `node-jit`): makes
    /// the tables on the path private, then the page read-only and
    /// executable (running), its copy-on-write mark cleared: a frame still
    /// shared is copied when the page is written next ([`resolve_write`]).
    /// Returns `false` for any other page. The caller flushes the TLB entry
    /// for `virt` on every CPU, whatever this returns (a table on the path
    /// may have been replaced), and makes the page's contents visible to
    /// instruction fetches before the cell runs it.
    ///
    /// [`resolve_write`]: Self::resolve_write
    pub fn resolve_exec(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        virt: u64,
    ) -> Result<bool, MapError> {
        let Some((slot, ..)) = self.walk_private(mem, frames, virt, || ())? else {
            return Ok(false);
        };
        let entry = mem.read_u64(slot);
        let flags = F::flags(entry);
        if !flags.contains(PageFlags::WRITE_OR_EXEC) {
            return Ok(false);
        }
        if flags.is_executable() {
            return Ok(true); // already running (a stale TLB entry faulted)
        }
        let read_only = F::with_cow(F::with_leaf_writable(entry, false), false);
        mem.write_u64(slot, F::with_leaf_executable(read_only, true));
        Ok(true)
    }

    /// Walks to the leaf for `virt`, making every table on the way private
    /// and writable. Returns the leaf's slot and level and the slot of the
    /// table entry above it, or `None` if there is no leaf (the walk stops at the first empty entry). The upper half is
    /// the kernel's, shared by every cell on x86_64: never walked, so no cell
    /// write or mapping change reaches it (spec `isolation`). Inlined: it is
    /// most of a copy-on-write fault, and with `resolve_exec` calling it too
    /// the compiler would otherwise make it a call of its own. Calls
    /// `replaced` after each table on the way it replaced by a copy: `virt`
    /// is then to be flushed, on failure too.
    #[inline(always)]
    fn walk_private(
        &self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        virt: u64,
        mut replaced: impl FnMut(),
    ) -> Result<Option<(u64, u32, u64)>, MapError> {
        if virt >= LOWER_HALF_END {
            return Ok(None);
        }
        let mut table = self.root();
        let mut above = 0;
        for level in (0..=3).rev() {
            let slot = table + index(virt, level) * 8;
            let entry = mem.read_u64(slot);
            if !F::is_valid(entry) {
                return Ok(None);
            }
            if F::is_leaf(entry, level) {
                return Ok(Some((slot, level, above)));
            }
            above = slot;
            table = match F::table_writable(entry) {
                true => F::address(entry),
                false => {
                    let private = private_table::<F>(mem, frames, slot, entry, level)?;
                    if private != F::address(entry) {
                        replaced();
                    }
                    private
                }
            };
        }
        Ok(None)
    }

    /// Frees the user half: drops this hierarchy's reference to every table
    /// and page it reaches, freeing those it held alone, then the root. A
    /// table still shared with another hierarchy is left to it whole.
    pub fn destroy_lower_half(self, mem: &mut impl PhysicalMemory, frames: &mut impl Frames) {
        drop_below::<F>(mem, frames, self.root(), 3, ENTRIES / 2);
        frames.free(self.root(), PageSize::Small);
    }
}

/// Drops a hierarchy's reference to everything the first `entries` entries
/// of `table` (at `level`) reach, as [`PageTable::destroy_lower_half`] does.
fn drop_below<F: EntryFormat>(
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    table: u64,
    level: u32,
    entries: u64,
) {
    // Most entries are empty: four at a time.
    for at in (table..table + entries * 8).step_by(32) {
        let four = [0, 8, 16, 24].map(|off| mem.read_u64(at + off));
        if four[0] | four[1] | four[2] | four[3] == 0 {
            continue;
        }
        for entry in four {
            if F::is_valid(entry) {
                drop_entry::<F>(mem, frames, entry, level);
            }
        }
    }
}

/// How many entries of the last-level `table` from the valid one at `i` on
/// map pages that follow each other in memory, with the same flags.
fn run_from(mem: &impl PhysicalMemory, table: u64, i: u64) -> u64 {
    let first = mem.read_u64(table + i * 8);
    let odd = |n| mem.read_u64(table + (i + n) * 8) ^ (first + n * FRAME_SIZE);
    let mut n = 1;
    while i + n + 4 <= ENTRIES && odd(n) | odd(n + 1) | odd(n + 2) | odd(n + 3) == 0 {
        n += 4;
    }
    while i + n < ENTRIES && odd(n) == 0 {
        n += 1;
    }
    n
}

/// Drops the references of the last-level `table`, pages that follow each
/// other in memory together.
fn drop_pages<F: EntryFormat>(mem: &impl PhysicalMemory, frames: &mut impl Frames, table: u64) {
    let (mut first, mut count) = (0, 0);
    let mut i = 0;
    while i < ENTRIES {
        let entry = mem.read_u64(table + i * 8);
        if !F::is_valid(entry) {
            i += 1;
            // Most entries are empty: four at a time.
            let four = |i: u64| (i..i + 4).fold(0, |any, i| any | mem.read_u64(table + i * 8));
            while i + 4 <= ENTRIES && four(i) == 0 {
                i += 4;
            }
            continue;
        }
        let page = F::address(entry);
        if page != first + count * FRAME_SIZE {
            if count > 0 {
                frames.free_run(first, count);
            }
            (first, count) = (page, 0);
        }
        let run = run_from(mem, table, i);
        count += run;
        i += run;
    }
    if count > 0 {
        frames.free_run(first, count);
    }
}

/// Drops the reference valid `entry`, of a table at `level`, holds: a
/// page's, or a table's and, if no other hierarchy shares that table, those
/// of everything below it.
fn drop_entry<F: EntryFormat>(
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    entry: u64,
    level: u32,
) {
    if level == 0 {
        // The size is a constant here, which `free` is inlined with.
        frames.free(F::address(entry), PageSize::Small);
    } else if F::is_leaf(entry, level) {
        let size = leaf_size(level);
        frames.free(F::address(entry) & !(size.bytes() - 1), size);
    } else {
        let next = F::address(entry);
        if !frames.is_shared(next, PageSize::Small) {
            match level {
                1 => drop_pages::<F>(mem, frames, next),
                _ => drop_below::<F>(mem, frames, next, level - 1, ENTRIES),
            }
        }
        frames.free(next, PageSize::Small);
    }
}

/// Makes the table that `entry` (in `slot`, at `level`) points to private to
/// the hierarchy holding `slot`, and writable through it; returns the table.
/// A shared table is copied: both copies then point at everything below,
/// with one more reference each, and no writes through either (invariant).
#[inline]
fn private_table<F: EntryFormat>(
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    slot: u64,
    entry: u64,
    level: u32,
) -> Result<u64, MapError> {
    let next = F::address(entry);
    if F::table_writable(entry) {
        return Ok(next);
    }
    if !frames.is_shared(next, PageSize::Small) {
        mem.write_u64(slot, F::with_table_writable(entry, true));
        return Ok(next);
    }
    let copy = frames
        .alloc_copy(next, PageSize::Small)
        .ok_or(MapError::OutOfFrames)?;
    mem.copy(next, copy, FRAME_SIZE);
    // Most entries are empty: four at a time.
    for at in (0..FRAME_SIZE).step_by(32) {
        let four = [0, 8, 16, 24].map(|off| mem.read_u64(next + at + off));
        if four[0] | four[1] | four[2] | four[3] == 0 {
            continue;
        }
        for (at, e) in (at..).step_by(8).zip(four) {
            if !F::is_valid(e) {
                continue;
            }
            let leaf = F::is_leaf(e, level - 1);
            let size = match leaf {
                true => leaf_size(level - 1),
                false => PageSize::Small,
            };
            frames.share(F::address(e) & !(size.bytes() - 1), size);
            let shared = if leaf {
                copy_on_write::<F>(e)
            } else {
                F::with_table_writable(e, false)
            };
            mem.write_u64(next + at, shared);
            mem.write_u64(copy + at, shared);
        }
    }
    mem.write_u64(
        slot,
        F::with_table_writable(F::with_address(entry, copy), true),
    );
    frames.free_copied(next, PageSize::Small);
    Ok(copy)
}

/// The leaf `entry` of a page that has another holder: copy-on-write if it
/// was writable.
#[inline(always)]
fn copy_on_write<F: EntryFormat>(entry: u64) -> u64 {
    match F::flags(entry).is_writable() {
        true => F::with_cow(F::with_leaf_writable(entry, false), true),
        false => entry,
    }
}

/// Marks the leaf `entry` in `slot` [`copy_on_write`], as its page has another
/// holder now, and returns it. For an entry no CPU has a writable translation
/// of, a table above it forbidding writes or its hierarchy not running: none
/// is flushed. The next write resolves the mark, in place if the page has one
/// holder again.
fn lend<F: EntryFormat>(mem: &mut impl PhysicalMemory, slot: u64, entry: u64) -> u64 {
    let shared = copy_on_write::<F>(entry);
    if shared != entry {
        mem.write_u64(slot, shared);
    }
    shared
}

/// The size of the page a leaf at `level` maps.
fn leaf_size(level: u32) -> PageSize {
    match level {
        0 => PageSize::Small,
        1 => PageSize::Large,
        _ => PageSize::Huge,
    }
}

/// Bytes mapped by entry `e` at `level` if it is a leaf, else one frame.
fn leaf_bytes<F: EntryFormat>(e: u64, level: u32) -> u64 {
    if F::is_leaf(e, level) {
        leaf_size(level).bytes()
    } else {
        FRAME_SIZE
    }
}

/// Splits the shared 2 MiB page that `entry` in `slot` maps, for a write
/// to `virt` (design D1 of `cow-small-pages`): a table of 512 entries
/// takes its place, each mapping one of the page's 4 KiB frames
/// copy-on-write, but the one `virt` lies in, which maps a private copy
/// with the permissions of `writable`, or the page's own if no one else
/// holds it any more. This hierarchy holds one reference per entry from
/// then on ([`Frames::split`]). The large entry goes
/// break-before-make, as a copy's does. Returns `false`, changing
/// nothing, with no table ([`Frames::alloc_table`]) or if `frames`
/// cannot count the page so: the page is then copied whole.
fn split_large<F: EntryFormat>(
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    tlb: &mut impl Tlb,
    slot: u64,
    entry: u64,
    writable: u64,
    virt: u64,
) -> Result<bool, MapError> {
    let page = F::address(entry) & !(crate::LARGE_PAGE_SIZE - 1);
    let Some(table) = frames.alloc_table(page) else {
        return Ok(false);
    };
    let Some(copy) = frames.alloc_copy(page, PageSize::Small) else {
        frames.free_table(page, table);
        return Err(MapError::OutOfFrames);
    };
    if !frames.split(page) {
        frames.undo_copy(page, copy);
        frames.free_table(page, table);
        return Ok(false);
    }
    let written = index(virt, 0);
    let leaf = F::leaf(page, PageSize::Small, F::flags(entry)) | entry & F::FILE;
    let read_only = F::with_cow(F::with_leaf_writable(leaf, false), true) | entry & F::ZERO;
    // The address is the entry's low bits from bit 12: the next part's
    // entry is the word plus 4 KiB.
    for i in 0..ENTRIES {
        mem.write_u64(table + i * 8, read_only + i * FRAME_SIZE);
    }
    let part = page + written * FRAME_SIZE;
    let shared = frames.is_shared(part, PageSize::Small);
    let mine = if shared { copy } else { part };
    if shared {
        mem.copy(part, copy, FRAME_SIZE);
    }
    let private = F::leaf(mine, PageSize::Small, F::flags(writable)) | entry & F::FILE;
    mem.write_u64(table + written * 8, private);
    mem.write_u64(slot, 0);
    tlb.flush_page(virt & !(crate::LARGE_PAGE_SIZE - 1));
    mem.write_u64(slot, with_copies(F::table(table), 1));
    match shared {
        true => frames.free_copied(part, PageSize::Small),
        false => frames.undo_copy(page, copy),
    }
    Ok(true)
}

/// Splits the clean 2 MiB page that the large entry at `slot` maps, held by
/// this hierarchy alone, on its first write, to `virt` (design D1 of
/// `smaller-diffs`): a table of 512 entries takes its place, each mapping
/// one of the page's 4 KiB frames, clean, but the one `virt` lies in, which
/// maps its frame as `writable` says. Nothing is copied: only that frame is
/// in the next diff. The table is the page's ([`Frames::alloc_table`]);
/// the large entry goes break-before-make, as
/// [`split_large`]'s does. Returns `false`, changing nothing, for a
/// write-or-execute page (left whole, as one that is not clean), with no
/// frame for the table or if `frames` cannot count the page by its frames.
#[cold]
#[inline(never)]
fn split_clean<F: EntryFormat>(
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    tlb: &mut impl Tlb,
    slot: u64,
    writable: u64,
    virt: u64,
) -> bool {
    // Here, not in the fault's path: `clean` there stays a branch.
    if F::flags(mem.read_u64(slot)).contains(PageFlags::WRITE_OR_EXEC) {
        return false;
    }
    let page = F::address(writable) & !(crate::LARGE_PAGE_SIZE - 1);
    let Some(table) = frames.alloc_table(page) else {
        return false;
    };
    if !frames.split(page) {
        frames.free_table(page, table);
        return false;
    }
    let small = F::leaf(page, PageSize::Small, F::flags(writable)) | writable & F::FILE;
    // The address is the entry's low bits from bit 12: the next frame's
    // entry is the word plus 4 KiB.
    let clean = F::with_clean(F::with_leaf_writable(small, false), true);
    for i in 0..ENTRIES {
        mem.write_u64(table + i * 8, clean + i * FRAME_SIZE);
    }
    let written = index(virt, 0);
    mem.write_u64(table + written * 8, small + written * FRAME_SIZE);
    mem.write_u64(slot, 0);
    tlb.flush_page(virt & !(crate::LARGE_PAGE_SIZE - 1));
    mem.write_u64(slot, with_copies(F::table(table), 1));
    true
}

/// Copies made in the table of a split 2 MiB page, counted in bits of the
/// table entry above it that both architectures ignore (bits 52 to 58 of
/// a table descriptor on AArch64, of a PDE pointing to a page table on
/// x86_64): 0 for a table that splits no page (design D5 of
/// `cow-small-pages`). An estimate: a fork's copy of the table starts
/// from its source's count, as only whether a hierarchy writes much of a
/// page matters.
const COPIES_SHIFT: u32 = 52;
const COPIES_MASK: u64 = 0x7f << COPIES_SHIFT;
/// A count that no copy changes any more: the page was not promoted, or is
/// to stay split ([`PageTable::keep_split`], [`PageTable::split_page`]).
const COPIES_FULL: u64 = 0x7f;
/// The fault at which the rest of a split page is copied too and the page
/// mapped whole again (design D5 of `cow-small-pages`): from the second
/// on, each fault copies a group, so the page is promoted after 4 groups
/// (design D2 of `cow-groups`).
const PROMOTE: u64 = 6;
/// The parts of a split page a write makes its own together, aligned: 32
/// KiB (design D2 of `cow-groups`). At most 8: [`Tlb::flush_some`] takes
/// a bit per part.
pub const GROUP: u64 = 8;
const _: () = assert!(GROUP <= 8 && ENTRIES.is_multiple_of(GROUP));

fn copies_in(entry: u64) -> u64 {
    (entry & COPIES_MASK) >> COPIES_SHIFT
}

fn with_copies(entry: u64, copies: u64) -> u64 {
    (entry & !COPIES_MASK) | copies << COPIES_SHIFT
}

/// Makes the other parts of the group of `virt` in the last-level `table`
/// of a split page this hierarchy's own, after the part written (design
/// D1, D5 and D6 of `cow-groups`): a part still shared is copied into a
/// frame from [`Frames::alloc_spare`], one no one else holds any more is
/// made writable in place; a part that is invalid, writable already, not
/// copy-on-write, write-or-execute or clean is left as it is. The first
/// part refused a frame ends the group: the parts copied so far are
/// mapped, the rest stay copy-on-write. Copied parts go break-before-make,
/// with one flush for all of them.
#[inline(never)]
fn copy_group<F: EntryFormat>(
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    tlb: &mut impl Tlb,
    table: u64,
    virt: u64,
) {
    let written = index(virt, 0);
    let first = written & !(GROUP - 1);
    let mut copies = [(0, 0); GROUP as usize];
    let mut parts = 0u8;
    for i in first..first + GROUP {
        let slot = table + i * 8;
        let e = mem.read_u64(slot);
        let flags = F::flags(e);
        if i == written
            || !F::is_valid(e)
            || flags.is_writable()
            || !flags.contains(PageFlags::COPY_ON_WRITE)
            || flags.contains(PageFlags::WRITE_OR_EXEC)
            || F::is_clean(e)
        {
            continue;
        }
        let writable = F::with_cow(F::with_leaf_writable(e, true), false);
        let frame = F::address(e);
        if !frames.is_shared(frame, PageSize::Small) {
            mem.write_u64(slot, writable); // only write permission added
            continue;
        }
        let Some(copy) = frames.alloc_spare(frame) else {
            break;
        };
        mem.copy(frame, copy, FRAME_SIZE);
        copies[(i - first) as usize] = (F::with_address(writable, copy), frame);
        parts |= 1 << (i - first);
    }
    if parts == 0 {
        return;
    }
    let copied = |k: u64| parts & (1 << k) != 0;
    for k in (0..GROUP).filter(|&k| copied(k)) {
        mem.write_u64(table + (first + k) * 8, 0);
    }
    tlb.flush_some(
        (virt & !(crate::LARGE_PAGE_SIZE - 1)) + first * FRAME_SIZE,
        parts,
    );
    for k in (0..GROUP).filter(|&k| copied(k)) {
        let (new, old) = copies[k as usize];
        mem.write_u64(table + (first + k) * 8, new);
        frames.free_copied(old, PageSize::Small);
    }
}

/// Copies every 4 KiB part the last-level `table` maps into one private
/// 2 MiB page, if a 2 MiB block is free and every entry is mapped with the
/// same permissions once its copy-on-write is resolved, and maps that page
/// in place of the table entry at `above` (design D5 of
/// `cow-small-pages`): cleared, the parts' translations flushed, the parts
/// copied, then the 2 MiB entry written. Each part's reference and the
/// table go back. Returns whether it did; the mapping is as before
/// otherwise.
fn promote<F: EntryFormat>(
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    tlb: &mut impl Tlb,
    above: u64,
    table: u64,
    virt: u64,
) -> bool {
    // Each entry compared as a word, without its address, with the last
    // one checked, and when they differ by its flags once its copy-on-write
    // is resolved: the parts written are private, and the CPU sets
    // accessed and dirty bits of its own on those it touched; both come in
    // runs.
    let plain = |e: u64| {
        let r = F::with_cow(e, false);
        let r = if r != e {
            F::with_leaf_writable(r, true)
        } else {
            e
        };
        F::with_address(r, 0)
    };
    let mut last = mem.read_u64(table);
    let flags = F::flags(plain(last));
    if !F::is_valid(last) || !flags.is_writable() {
        return false;
    }
    let Some(page) = frames.alloc_large() else {
        return false;
    };
    // Out of every CPU's reach first: another one running the cell may be
    // writing the parts that are private already.
    let base = virt & !(crate::LARGE_PAGE_SIZE - 1);
    let entry = mem.read_u64(above);
    mem.write_u64(above, 0);
    tlb.flush_pages(base, ENTRIES);
    // Checked and copied in one pass, in runs of parts that follow each
    // other in memory, as the parts still shared do; a page found mixed
    // gives its copy back.
    let (mut from, mut at, mut len) = (0, 0, 0);
    let mut i = 0;
    while i < ENTRIES {
        let e = mem.read_u64(table + i * 8);
        let frame = F::address(e);
        if F::with_address(e, 0) != F::with_address(last, 0) {
            let same = F::flags(plain(e)) == flags && (e ^ last) & F::FILE == 0;
            if !F::is_valid(e) || !same {
                mem.write_u64(above, entry);
                frames.free(page, PageSize::Large);
                return false;
            }
            last = e;
        }
        let run = run_from(mem, table, i);
        if len > 0 && frame == from + len {
            len += run * FRAME_SIZE;
        } else {
            if len > 0 {
                mem.copy(from, page + at, len);
            }
            (from, at, len) = (frame, i * FRAME_SIZE, run * FRAME_SIZE);
        }
        i += run;
    }
    mem.copy(from, page + at, len);
    drop_pages::<F>(mem, frames, table);
    let mark = last & F::FILE;
    mem.write_u64(above, F::leaf(page, PageSize::Large, flags) | mark);
    frames.free(table, PageSize::Small);
    true
}

/// Copies the 2 MiB page at `page` into 512 private 4 KiB frames, when no
/// whole 2 MiB block is free, and returns a table mapping them with the
/// permissions of the large entry `writable` (design D8 of
/// `add-sockets-and-poll`). `replaces`: for whoever holds `page`, in its
/// place. Gives everything back if frames run out.
fn copy_as_small_pages<F: EntryFormat, A: Frames>(
    mem: &mut impl PhysicalMemory,
    frames: &mut A,
    page: u64,
    writable: u64,
    replaces: bool,
) -> Result<u64, MapError> {
    let alloc = |frames: &mut A| match replaces {
        true => frames.alloc_copy(page, PageSize::Small),
        false => frames.alloc(),
    };
    let undo = |frames: &mut A, copy| match replaces {
        true => frames.undo_copy(page, copy),
        false => frames.free(copy, PageSize::Small),
    };
    let table = alloc(frames).ok_or(MapError::OutOfFrames)?;
    let flags = F::flags(writable);
    for i in 0..ENTRIES {
        let Some(copy) = alloc(frames) else {
            for j in 0..i {
                undo(frames, F::address(mem.read_u64(table + j * 8)));
            }
            undo(frames, table);
            return Err(MapError::OutOfFrames);
        };
        mem.copy(page + i * FRAME_SIZE, copy, FRAME_SIZE);
        let leaf = F::with_cow(F::leaf(copy, PageSize::Small, flags), false);
        mem.write_u64(table + i * 8, leaf | writable & F::FILE);
    }
    Ok(table)
}

#[cfg(test)]
mod tests;
