use super::*;
use crate::paging::{Aarch64, PageFlags, X86_64};
use proptest::prelude::*;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use std::collections::BTreeMap;

/// Frames with reference counts; panics on a bad or double free.
#[derive(Default)]
struct Counted {
    next: u64,
    refs: BTreeMap<u64, (u32, PageSize)>,
    recycled: Vec<u64>,
    /// No whole 2 MiB block left: `alloc_large` fails.
    no_large: bool,
    /// Small frames `alloc` still serves, if bounded.
    budget: Option<usize>,
    /// References as a whole to each 2 MiB page counted by its 4 KiB
    /// frames (`split`): together one of each frame's.
    wholes: BTreeMap<u64, u32>,
    /// `split` refuses, as frames that cannot count so do.
    no_split: bool,
}

impl Counted {
    fn take(&mut self, size: PageSize) -> u64 {
        let phys = match size {
            PageSize::Small => self.recycled.pop().unwrap_or_else(|| {
                self.next += FRAME_SIZE;
                (1 << 30) + self.next
            }),
            _ => {
                self.next = (self.next + (2 << 20)) & !((2 << 20) - 1);
                self.next += 2 << 20;
                (1 << 32) + self.next
            }
        };
        assert!(self.refs.insert(phys, (1, size)).is_none());
        phys
    }

    /// Pages with a reference; one a cell maps whole is one page, split by
    /// others or not.
    fn live(&self) -> usize {
        self.refs.len() - 511 * self.wholes.len()
    }

    /// References to the page at `phys`.
    fn count(&self, phys: u64) -> u32 {
        self.refs.get(&phys).map_or(0, |r| r.0)
    }

    fn parts(page: u64) -> impl Iterator<Item = u64> {
        (0..512).map(move |i| page + i * FRAME_SIZE)
    }

    /// A 2 MiB page split and held alone, then mapped whole again (design
    /// D1 of `smaller-diffs`), counts as the page held whole, as the
    /// kernel's counts do: taken as a whole here when next used so.
    fn whole_again(&mut self, page: u64) {
        if self.wholes.contains_key(&page)
            || self.refs.get(&page).is_none_or(|r| r.1 != PageSize::Small)
        {
            return;
        }
        for p in Self::parts(page) {
            assert_eq!(
                self.refs.remove(&p),
                Some((1, PageSize::Small)),
                "{p:#x} held alone"
            );
        }
        self.refs.insert(page, (1, PageSize::Large));
    }
}

impl Frames for Counted {
    fn alloc(&mut self) -> Option<u64> {
        if let Some(left) = &mut self.budget {
            *left = left.checked_sub(1)?;
        }
        Some(self.take(PageSize::Small))
    }
    fn alloc_large(&mut self) -> Option<u64> {
        (!self.no_large).then(|| self.take(PageSize::Large))
    }
    fn free(&mut self, phys: u64, size: PageSize) {
        if size == PageSize::Large {
            self.whole_again(phys);
        }
        if size == PageSize::Large
            && let Some(wholes) = self.wholes.get_mut(&phys)
        {
            *wholes -= 1;
            if *wholes == 0 {
                self.wholes.remove(&phys);
                Self::parts(phys).for_each(|p| self.free(p, PageSize::Small));
            }
            return;
        }
        let (count, s) = self
            .refs
            .get_mut(&phys)
            .unwrap_or_else(|| panic!("free of unknown {phys:#x}"));
        assert!(*s == size, "size of {phys:#x}");
        *count -= 1;
        if *count == 0 {
            self.refs.remove(&phys);
            if size == PageSize::Small {
                self.recycled.push(phys);
            }
        }
    }
    fn share(&mut self, phys: u64, size: PageSize) {
        if size == PageSize::Large {
            self.whole_again(phys);
        }
        if size == PageSize::Large
            && let Some(wholes) = self.wholes.get_mut(&phys)
        {
            *wholes += 1;
            return;
        }
        let (count, s) = self
            .refs
            .get_mut(&phys)
            .unwrap_or_else(|| panic!("share of unknown {phys:#x}"));
        assert!(*s == size, "size of {phys:#x}");
        *count += 1;
    }
    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        match self.wholes.get(&phys) {
            Some(&n) if size == PageSize::Large => {
                n > 1 || Self::parts(phys).any(|p| self.count(p) > 1)
            }
            _ => self.count(phys) > 1,
        }
    }
    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        let page = phys & !((2 << 20) - 1);
        self.wholes.contains_key(&page) || (0..count).any(|i| self.count(phys + i * FRAME_SIZE) > 1)
    }
    fn split(&mut self, phys: u64) -> bool {
        if self.no_split {
            return false;
        }
        let others = match self.wholes.remove(&phys) {
            Some(n) => n - 1,
            None => {
                let (count, size) = self.refs.remove(&phys).expect("split of unknown page");
                assert_eq!(size, PageSize::Large, "split of a small page");
                Self::parts(phys).for_each(|p| {
                    self.refs.insert(p, (1, PageSize::Small));
                });
                count - 1
            }
        };
        if others > 0 {
            self.wholes.insert(phys, others);
            Self::parts(phys).for_each(|p| self.share(p, PageSize::Small));
        }
        true
    }
}

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);
const RO: PageFlags = PageFlags::USER.union(PageFlags::NO_EXECUTE);
/// A write-or-execute page, writing (change `node-jit`).
const WX: PageFlags = RW.union(PageFlags::WRITE_OR_EXEC);

struct World<F> {
    mem: FakePhysicalMemory,
    frames: Counted,
    _f: core::marker::PhantomData<F>,
}

impl<F: EntryFormat> World<F> {
    fn new() -> Self {
        Self {
            mem: FakePhysicalMemory::new(),
            frames: Counted::default(),
            _f: core::marker::PhantomData,
        }
    }

    fn table(&mut self) -> PageTable<F> {
        let frames = &mut self.frames;
        PageTable::new(&mut self.mem, &mut || frames.alloc()).unwrap()
    }

    fn map(&mut self, pt: &PageTable<F>, virt: u64, size: PageSize, flags: PageFlags) {
        self.map_of(false, pt, virt, size, flags);
    }

    fn map_file(&mut self, pt: &PageTable<F>, virt: u64, size: PageSize, flags: PageFlags) {
        self.map_of(true, pt, virt, size, flags);
    }

    fn map_of(
        &mut self,
        file: bool,
        pt: &PageTable<F>,
        virt: u64,
        size: PageSize,
        flags: PageFlags,
    ) {
        pt.unshare_path(
            &mut self.mem,
            &mut self.frames,
            &mut RecordingTlb::default(),
            virt,
        )
        .unwrap();
        let page = match size {
            PageSize::Small => self.frames.alloc(),
            _ => self.frames.alloc_large(),
        }
        .unwrap();
        self.mem.write_u64(page, 0);
        let frames = &mut self.frames;
        let (mem, alloc) = (&mut self.mem, &mut || frames.alloc());
        match file {
            true => pt.map_file(mem, alloc, virt, page, size, flags),
            false => pt.map(mem, alloc, virt, page, size, flags),
        }
        .unwrap();
    }

    fn unmap(&mut self, pt: &PageTable<F>, virt: u64) {
        pt.unshare_path(
            &mut self.mem,
            &mut self.frames,
            &mut RecordingTlb::default(),
            virt,
        )
        .unwrap();
        let (phys, size) = pt
            .unmap(&mut self.mem, &mut RecordingTlb::default(), virt)
            .unwrap();
        self.frames.free(phys, size);
    }

    /// Writes like a cell: resolves copy-on-write first if needed.
    fn write(&mut self, pt: &PageTable<F>, virt: u64, value: u64) -> bool {
        let t = pt.translate(&self.mem, virt).unwrap();
        if !t.flags.is_writable()
            && !pt
                .resolve_write_wx(
                    &mut self.mem,
                    &mut self.frames,
                    &mut RecordingTlb::default(),
                    virt,
                )
                .unwrap()
        {
            return false;
        }
        let t = pt.translate(&self.mem, virt).unwrap();
        assert!(t.flags.is_writable(), "writable after resolving");
        self.mem.write_u64(t.phys & !7, value);
        true
    }

    /// Zeros the page at `virt`, of 2 MiB from there on; whether there was
    /// one to zero.
    fn zero(&mut self, pt: &PageTable<F>, virt: u64) -> Result<bool, MapError> {
        let tlb = &mut RecordingTlb::default();
        let (at, end) = (virt & !0xfff, virt + (2 << 20));
        pt.zero_page(&mut self.mem, &mut self.frames, tlb, at, end & !0xfff)
            .map(|next| next.is_some())
    }

    /// The page `virt` lies in.
    fn page(&self, pt: &PageTable<F>, virt: u64) -> u64 {
        let t = pt.translate(&self.mem, virt).unwrap();
        t.phys & !(t.size.bytes() - 1)
    }

    /// The address of the last-level entry that maps `virt`.
    fn slot(&self, pt: &PageTable<F>, virt: u64) -> u64 {
        let mut table = pt.root();
        for level in (1..4).rev() {
            table = F::address(self.mem.read_u64(table + index(virt, level) * 8));
        }
        table + index(virt, 0) * 8
    }

    /// Whether the page at `virt`, of any size, carries the clean mark.
    fn clean(&self, pt: &PageTable<F>, virt: u64) -> bool {
        let mut table = pt.root();
        for level in (0..4).rev() {
            let entry = self.mem.read_u64(table + index(virt, level) * 8);
            if F::is_leaf(entry, level) {
                return F::is_clean(entry);
            }
            table = F::address(entry);
        }
        unreachable!("level 0 is a leaf")
    }

    fn flags(&self, pt: &PageTable<F>, virt: u64) -> PageFlags {
        pt.translate(&self.mem, virt).unwrap().flags
    }

    /// Every page of the user half and how it is mapped.
    fn leaves(&self, pt: &PageTable<F>) -> Vec<(u64, u64, PageSize, PageFlags)> {
        let mut out = Vec::new();
        pt.for_each_lower_leaf(&self.mem, &mut |v, p, s, f| out.push((v, p, s, f)));
        out
    }

    fn read(&self, pt: &PageTable<F>, virt: u64) -> u64 {
        self.mem
            .read_u64(pt.translate(&self.mem, virt).unwrap().phys & !7)
    }

    /// Fetches an instruction like a cell: resolves a writing
    /// write-or-execute page first if needed; returns whether it may run.
    fn fetch(&mut self, pt: &PageTable<F>, virt: u64) -> bool {
        if self.flags(pt, virt).is_executable() {
            return true;
        }
        if !pt
            .resolve_exec(&mut self.mem, &mut self.frames, virt)
            .unwrap()
        {
            return false;
        }
        let flags = self.flags(pt, virt);
        assert!(flags.is_executable() && !flags.is_writable(), "running");
        true
    }
}

/// No leaf of `pt` allows writes and instruction fetches at once, and every
/// write-or-execute page is writing or running (change `node-jit`).
fn assert_never_wx<F: EntryFormat>(w: &World<F>, pt: &PageTable<F>) {
    for (virt, _, _, f) in w.leaves(pt) {
        assert!(
            !(f.is_writable() && f.is_executable()),
            "{virt:#x} writable and executable: {f:?}"
        );
        if f.contains(PageFlags::WRITE_OR_EXEC) {
            let cow = f.contains(PageFlags::COPY_ON_WRITE);
            let writing = (f.is_writable() || cow) && !f.is_executable();
            let running = !f.is_writable() && !cow && f.is_executable();
            assert!(writing || running, "{virt:#x} in no state: {f:?}");
        }
    }
}

/// A write-or-execute page alone: written while writing, made running by a
/// fetch (same frame, read-only, executable), made writing again by a write
/// (same frame, writable, not executable), and so on; an ordinary page
/// never runs.
fn wx_page_flips_on_faults<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let pt = w.table();
    w.map(&pt, 0x1000, PageSize::Small, WX);
    w.map(&pt, 0x2000, PageSize::Small, RW);
    let frame = w.page(&pt, 0x1000);
    for round in 1..4 {
        assert!(w.write(&pt, 0x1000, round));
        let f = w.flags(&pt, 0x1000);
        assert!(f.is_writable() && !f.is_executable(), "writing {f:?}");
        assert!(w.fetch(&pt, 0x1008));
        assert_eq!(w.read(&pt, 0x1000), round);
        assert_eq!(w.page(&pt, 0x1000), frame, "never copied");
        assert_eq!(
            pt.resolve_exec(&mut w.mem, &mut w.frames, 0x1000),
            Ok(true),
            "a stale fault changes nothing"
        );
        assert_never_wx(&w, &pt);
    }
    assert!(w.fetch(&pt, 0x1000));
    let mut tlb = RecordingTlb::default();
    assert_eq!(
        pt.resolve_write(&mut w.mem, &mut w.frames, &mut tlb, 0x1000),
        Ok(false),
        "copy-on-write resolution leaves running pages to resolve_write_wx"
    );
    assert!(w.flags(&pt, 0x1000).is_executable());
    assert!(!w.fetch(&pt, 0x2000), "an ordinary page never runs");
    assert!(w.flags(&pt, 0x2000).is_writable());
    assert_eq!(
        pt.resolve_exec(&mut w.mem, &mut w.frames, 0x3000),
        Ok(false),
        "nothing mapped"
    );
    pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0);
}

/// After a fork, each side's changes between writing and running stay its
/// own: a fetch makes the tables private first, and a write copies the
/// frame still shared (spec `isolation`).
fn wx_pages_stay_private_after_fork<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, 0x1000, PageSize::Small, WX);
    w.map(&parent, 0x2000, PageSize::Small, WX);
    assert!(w.write(&parent, 0x1000, 1) && w.write(&parent, 0x2000, 2));
    assert!(w.fetch(&parent, 0x2000)); // one running, one writing
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let shared = w.page(&parent, 0x1000);
    // The child runs the writing page: its tables become its own, and the
    // parent's entry stays writing (copy-on-write now).
    assert!(w.fetch(&child, 0x1000));
    assert!(!w.flags(&parent, 0x1000).is_executable());
    assert_eq!(w.page(&child, 0x1000), shared, "running shares the frame");
    // Each rewrites both pages: private copies, the other's untouched.
    assert!(w.write(&child, 0x1000, 10) && w.write(&child, 0x2000, 20));
    assert_ne!(w.page(&child, 0x1000), shared);
    assert_eq!((w.read(&parent, 0x1000), w.read(&parent, 0x2000)), (1, 2));
    assert!(w.write(&parent, 0x2000, 3));
    assert!(w.fetch(&parent, 0x1000) && w.fetch(&parent, 0x2000));
    assert!(w.fetch(&child, 0x1000) && w.fetch(&child, 0x2000));
    assert_eq!((w.read(&parent, 0x1000), w.read(&parent, 0x2000)), (1, 3));
    assert_eq!((w.read(&child, 0x1000), w.read(&child, 0x2000)), (10, 20));
    for pt in [&parent, &child] {
        assert_never_wx(&w, pt);
        for at in [0x1000, 0x2000] {
            assert!(w.flags(pt, at).contains(PageFlags::WRITE_OR_EXEC));
        }
    }
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);
}

/// A clone (a template's instance) copies writing pages and shares running
/// ones, which a write then copies: the bit survives both ways.
fn wx_pages_in_clones<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let source = w.table();
    w.map(&source, 0x1000, PageSize::Small, WX);
    w.map(&source, 0x2000, PageSize::Small, WX);
    assert!(w.write(&source, 0x1000, 1) && w.write(&source, 0x2000, 2));
    assert!(w.fetch(&source, 0x2000));
    let copy = source
        .clone_lower_half(&mut w.mem, &mut w.frames, 0..LOWER_HALF_END)
        .unwrap();
    assert_ne!(w.page(&copy, 0x1000), w.page(&source, 0x1000), "copied");
    assert_eq!(w.page(&copy, 0x2000), w.page(&source, 0x2000), "shared");
    assert!(w.write(&copy, 0x2000, 20));
    assert_ne!(w.page(&copy, 0x2000), w.page(&source, 0x2000));
    assert_eq!(w.read(&source, 0x2000), 2);
    assert!(w.fetch(&copy, 0x1000) && w.fetch(&copy, 0x2000));
    assert_eq!((w.read(&copy, 0x1000), w.read(&copy, 0x2000)), (1, 20));
    for pt in [&source, &copy] {
        assert_never_wx(&w, pt);
    }
    for pt in [source, copy] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);
}

/// A clean page (change `diff-save`, design D1): unchanged since a tracked
/// save, so read-only in its entry with the clean mark.
const CLEAN: PageFlags = RO.union(PageFlags::CLEAN);

/// Resolves a write fault on `virt` through `resolve_write` alone, as the
/// kernel's copy-on-write path does.
fn resolve<F: EntryFormat>(w: &mut World<F>, pt: &PageTable<F>, virt: u64) -> bool {
    pt.resolve_write(
        &mut w.mem,
        &mut w.frames,
        &mut RecordingTlb::default(),
        virt,
    )
    .unwrap()
}

/// Its first write makes a clean 4 KiB page writable in place, same frame,
/// no longer clean; a read-only page that is not clean stays refused. (A
/// clean 2 MiB page splits instead: `clean_large_pages_split`.)
fn clean_pages_are_written_in_place<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let pt = w.table();
    w.map(&pt, 0x1000, PageSize::Small, CLEAN);
    w.map(&pt, 0x2000, PageSize::Small, RO);
    // The walk of its pages that asks for the marks shows a clean page as
    // its cell sees it: writable, and clean.
    let shown = |w: &World<F>| {
        let mut out = Vec::new();
        pt.for_each_lower_leaf_marked(&w.mem, true, &mut |_, _, _, f| out.push(f));
        out
    };
    let clean = RW | PageFlags::CLEAN;
    assert_eq!(shown(&w), [clean, RO]);
    let before = w.frames.live();
    {
        let at = 0x1000;
        let frame = w.page(&pt, at);
        assert!(w.clean(&pt, at));
        assert!(!w.flags(&pt, at).is_writable(), "read-only while clean");
        assert!(resolve(&mut w, &pt, at));
        let f = w.flags(&pt, at);
        assert!(f.is_writable(), "writable after its first write: {f:?}");
        assert!(!w.clean(&pt, at) && !f.contains(PageFlags::COPY_ON_WRITE));
        assert_eq!(w.page(&pt, at), frame, "in place, no copy");
        assert!(resolve(&mut w, &pt, at), "a stale fault changes nothing");
    }
    assert_eq!(w.frames.live(), before, "no frame taken");
    assert_eq!(shown(&w), [RW, RO]);
    assert!(
        !resolve(&mut w, &pt, 0x2000),
        "read-only, not clean: refused"
    );
    assert!(!w.flags(&pt, 0x2000).is_writable());
    pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0);
}

/// A clean page whose frame is shared, by a fork or a clone, or marked
/// copy-on-write too, is copied by its first write, and the copy is not
/// clean; the other holder still reads the old bytes.
fn shared_clean_pages_are_copied<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, 0x1000, PageSize::Small, CLEAN);
    w.map(&parent, 0x2000, PageSize::Small, RW);
    w.mem.write_u64(w.page(&parent, 0x1000), 7);
    assert!(w.write(&parent, 0x2000, 8));
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    // A clean page shared by the fork, without the copy-on-write mark.
    let shared = w.page(&parent, 0x1000);
    assert!(resolve(&mut w, &child, 0x1000));
    assert_ne!(w.page(&child, 0x1000), shared, "copied");
    w.mem.write_u64(w.page(&child, 0x1000), 70);
    assert!(resolve(&mut w, &parent, 0x1000));
    assert_eq!(w.page(&parent, 0x1000), shared, "alone again: in place");
    assert_eq!((w.read(&parent, 0x1000), w.read(&child, 0x1000)), (7, 70));
    // Clean and copy-on-write, as a resumed fork's page may be.
    let slot = w.slot(&parent, 0x2000);
    let entry = w.mem.read_u64(slot);
    assert!(F::flags(entry).contains(PageFlags::COPY_ON_WRITE));
    w.mem.write_u64(slot, F::with_clean(entry, true));
    let shared = w.page(&parent, 0x2000);
    assert!(resolve(&mut w, &parent, 0x2000));
    let f = w.flags(&parent, 0x2000);
    assert!(f.is_writable() && !w.clean(&parent, 0x2000), "{f:?}");
    assert_ne!(w.page(&parent, 0x2000), shared, "copied");
    assert_eq!(w.read(&child, 0x2000), 8);
    // A clone shares a clean page as it shares read-only ones.
    let copy = parent
        .clone_lower_half(&mut w.mem, &mut w.frames, 0..LOWER_HALF_END)
        .unwrap();
    w.map(&parent, 0x3000, PageSize::Small, CLEAN);
    let clean = parent
        .clone_lower_half(&mut w.mem, &mut w.frames, 0..LOWER_HALF_END)
        .unwrap();
    let shared = w.page(&parent, 0x3000);
    assert_eq!(w.page(&clean, 0x3000), shared);
    assert!(resolve(&mut w, &clean, 0x3000));
    assert_ne!(w.page(&clean, 0x3000), shared, "copied");
    assert!(!w.clean(&clean, 0x3000));
    assert!(
        w.clean(&parent, 0x3000),
        "the other holder's page stays clean"
    );
    for pt in [parent, child, copy, clean] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);
}

/// A clean write-or-execute page is never made writable by
/// `resolve_write`, which could leave it executable: `resolve_write_wx`
/// makes it writing, not executable and no longer clean.
fn clean_wx_pages_go_through_the_wx_path<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let pt = w.table();
    let running = PageFlags::USER | PageFlags::WRITE_OR_EXEC | PageFlags::CLEAN;
    w.map(&pt, 0x1000, PageSize::Small, running);
    assert!(!resolve(&mut w, &pt, 0x1000));
    assert!(w.flags(&pt, 0x1000).is_executable(), "unchanged");
    assert!(w.write(&pt, 0x1000, 1));
    let f = w.flags(&pt, 0x1000);
    assert!(f.is_writable() && !f.is_executable(), "{f:?}");
    assert!(!w.clean(&pt, 0x1000));
    assert_never_wx(&w, &pt);
    pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0);
}

/// A kept page (change `smaller-diffs`, design D2) is read-only for its
/// cell: a write to it is refused, mark and frame unchanged. The marked
/// walk shows it with its own flags and `CLEAN`; a fork keeps the mark
/// on both sides, and `protect` drops it.
fn kept_pages_stay_read_only<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    let kept = RO | PageFlags::KEPT;
    w.map(&parent, 0x1000, PageSize::Small, kept);
    w.map(&parent, 0x4000_0000_0000, PageSize::Large, kept);
    let shown = |w: &World<F>, pt: &PageTable<F>| {
        let mut out = Vec::new();
        pt.for_each_lower_leaf_marked(&w.mem, true, &mut |_, _, _, f| out.push(f));
        out
    };
    let marked = RO | PageFlags::CLEAN;
    assert_eq!(shown(&w, &parent), [marked, marked]);
    let mut plain = Vec::new();
    parent.for_each_lower_leaf(&w.mem, &mut |_, _, _, f| plain.push(f));
    assert_eq!(plain, [RO, RO], "no mark in any other walk");
    for at in [0x1000, 0x4000_0000_0000] {
        let (frame, entry) = (w.page(&parent, at), w.flags(&parent, at));
        assert!(!resolve(&mut w, &parent, at), "a write is refused");
        assert_eq!((w.page(&parent, at), w.flags(&parent, at)), (frame, entry));
    }
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    assert_eq!(shown(&w, &child), [marked, marked], "kept by a fork");
    assert!(!resolve(&mut w, &child, 0x1000));
    parent
        .protect(&mut w.mem, &mut RecordingTlb::default(), 0x1000, RO)
        .unwrap();
    assert_eq!(shown(&w, &parent), [RO, marked], "dropped by protect");
    assert_eq!(
        shown(&w, &child),
        [marked, marked],
        "the other holder's kept"
    );
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);
}

/// Where the tests below map a clean 2 MiB page.
const BIG: u64 = 0x4000_0000_0000;

/// A clean 2 MiB page held alone, its frame `i` holding `i` in its first
/// word; returns the page.
fn clean_big<F: EntryFormat>(w: &mut World<F>, pt: &PageTable<F>) -> u64 {
    w.map(pt, BIG, PageSize::Large, CLEAN);
    let page = w.page(pt, BIG);
    for i in 0..ENTRIES {
        w.mem.write_u64(page + i * FRAME_SIZE, i);
    }
    page
}

/// How `virt` is mapped: frame, size, flags and clean mark.
fn mapped<F: EntryFormat>(
    w: &World<F>,
    pt: &PageTable<F>,
    virt: u64,
) -> (u64, PageSize, PageFlags, bool) {
    let t = pt.translate(&w.mem, virt).unwrap();
    (
        t.phys & !(FRAME_SIZE - 1),
        t.size,
        t.flags,
        w.clean(pt, virt),
    )
}

/// Design D1 of `smaller-diffs`: the first write to a clean 2 MiB page
/// held alone splits it into 512 entries of its own frames, the one
/// written writable and the others clean; nothing is copied, and only a
/// table is taken. A second write to another frame is in place. With no
/// frame for the table, or frames that cannot count the page by its
/// frames, the page is made writable whole, as before.
fn clean_large_pages_split<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let pt = w.table();
    let page = clean_big(&mut w, &pt);
    let refs = w.frames.refs.len();
    assert!(resolve(&mut w, &pt, BIG + 5 * FRAME_SIZE));
    for i in 0..ENTRIES {
        let (frame, size, flags, clean) = mapped(&w, &pt, BIG + i * FRAME_SIZE);
        assert_eq!(
            (frame, size),
            (page + i * FRAME_SIZE, PageSize::Small),
            "frame {i}"
        );
        assert_eq!(flags.is_writable(), i == 5, "frame {i}: {flags:?}");
        assert_eq!(clean, i != 5, "frame {i}");
        assert!(!flags.contains(PageFlags::COPY_ON_WRITE));
        assert_eq!(
            w.frames.count(page + i * FRAME_SIZE),
            1,
            "counted by its frames"
        );
        assert_eq!(w.read(&pt, BIG + i * FRAME_SIZE), i, "no copy");
    }
    assert_eq!(
        w.frames.refs.len(),
        refs - 1 + 512 + 1,
        "its frames and a table"
    );
    let refs = w.frames.refs.len();
    assert!(resolve(&mut w, &pt, BIG + 9 * FRAME_SIZE));
    let (frame, _, flags, clean) = mapped(&w, &pt, BIG + 9 * FRAME_SIZE);
    assert_eq!(frame, page + 9 * FRAME_SIZE, "in place");
    assert!(flags.is_writable() && !clean);
    assert_eq!(w.frames.refs.len(), refs, "no frame taken");
    pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0);
    // No frame for the table, or frames that cannot split the page.
    for no_split in [false, true] {
        let mut w = World::<F>::new();
        let pt = w.table();
        let page = clean_big(&mut w, &pt);
        (w.frames.budget, w.frames.no_split) = (Some(usize::from(no_split)), no_split);
        let refs = w.frames.refs.len();
        assert!(resolve(&mut w, &pt, BIG + 5 * FRAME_SIZE));
        let (frame, size, flags, clean) = mapped(&w, &pt, BIG + 5 * FRAME_SIZE);
        assert_eq!((frame, size), (page + 5 * FRAME_SIZE, PageSize::Large));
        assert!(flags.is_writable() && !clean, "writable whole: {flags:?}");
        assert_eq!(w.frames.refs.len(), refs, "nothing taken");
        w.frames.budget = None;
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
        assert_eq!(w.frames.live(), 0);
    }
}

/// Design D1 of `smaller-diffs`, hostile: a split page clean-faulted once,
/// forked, written by both sides so that each copies, then clean-faulted
/// past 32 by both. Neither hierarchy's mapping changes frame for an
/// address it did not write, each reads its own bytes, and every frame
/// goes back.
fn split_pages_through_forks<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    let page = clean_big(&mut w, &parent);
    assert!(w.write(&parent, BIG, 1000));
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let mut want = [(0..ENTRIES).collect::<Vec<_>>(), (0..ENTRIES).collect()];
    want[0][0] = 1000;
    want[1][0] = 1000;
    let mut written = [vec![false; 512], vec![false; 512]];
    written[0][0] = true;
    let mut put = |w: &mut World<F>, side: usize, i: u64, value: u64| {
        let pt = [&parent, &child][side];
        assert!(w.write(pt, BIG + i * FRAME_SIZE, value));
        want[side][i as usize] = value;
        written[side][i as usize] = true;
        for (pt, (want, written)) in [&parent, &child].into_iter().zip(want.iter().zip(&written)) {
            for j in 0..ENTRIES {
                let at = BIG + j * FRAME_SIZE;
                assert_eq!(w.read(pt, at), want[j as usize], "frame {j}");
                // Frame 0, written before the fork, is not clean: a group
                // copies it (design D5 of `cow-groups`). Clean frames are
                // never copied unless written.
                if !written[j as usize] && j != 0 {
                    assert_eq!(w.page(pt, at), page + j * FRAME_SIZE, "frame {j} unwritten");
                }
            }
        }
    };
    put(&mut w, 1, 1, 2001);
    put(&mut w, 0, 2, 1002);
    for i in 3..40 {
        put(&mut w, 1, i, 2000 + i);
        put(&mut w, 0, i, 1000 + i);
    }
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);
}

#[test]
fn split_clean_aarch64() {
    clean_large_pages_split::<Aarch64>();
    split_pages_through_forks::<Aarch64>();
}

#[test]
fn split_clean_x86_64() {
    clean_large_pages_split::<X86_64>();
    split_pages_through_forks::<X86_64>();
}

#[test]
fn clean_aarch64() {
    clean_pages_are_written_in_place::<Aarch64>();
    shared_clean_pages_are_copied::<Aarch64>();
    clean_wx_pages_go_through_the_wx_path::<Aarch64>();
    kept_pages_stay_read_only::<Aarch64>();
}

#[test]
fn clean_x86_64() {
    clean_pages_are_written_in_place::<X86_64>();
    shared_clean_pages_are_copied::<X86_64>();
    clean_wx_pages_go_through_the_wx_path::<X86_64>();
    kept_pages_stay_read_only::<X86_64>();
}

#[test]
fn wx_aarch64() {
    wx_page_flips_on_faults::<Aarch64>();
    wx_pages_stay_private_after_fork::<Aarch64>();
    wx_pages_in_clones::<Aarch64>();
}

#[test]
fn wx_x86_64() {
    wx_page_flips_on_faults::<X86_64>();
    wx_pages_stay_private_after_fork::<X86_64>();
    wx_pages_in_clones::<X86_64>();
}

fn fork_shares_everything_and_writes_stay_private<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, 0x1000, PageSize::Small, RW);
    w.map(&parent, 0x40_0000, PageSize::Small, RO);
    w.map(&parent, 0x4000_0000_0000, PageSize::Large, RW);
    w.write(&parent, 0x1000, 11);
    w.write(&parent, 0x4000_0000_0008, 22);
    let before = w.frames.live();

    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    assert_eq!(
        w.frames.live(),
        before + 1,
        "a fork allocates only the root"
    );
    assert_eq!(
        child.lower_half_tables(&w.mem),
        parent.lower_half_tables(&w.mem)
    );
    for pt in [&parent, &child] {
        assert!(
            !pt.translate(&w.mem, 0x1000).unwrap().flags.is_writable(),
            "shared: read-only"
        );
        assert_eq!(w.read(pt, 0x1000), 11);
    }

    assert!(w.write(&child, 0x1000, 33));
    assert_eq!((w.read(&parent, 0x1000), w.read(&child, 0x1000)), (11, 33));
    assert!(
        w.write(&parent, 0x4000_0000_0008, 44),
        "2 MiB pages are copied too"
    );
    assert_eq!(w.read(&child, 0x4000_0000_0008), 22);
    assert!(
        !w.write(&child, 0x40_0000, 1),
        "a read-only page stays read-only"
    );

    parent.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.read(&child, 0x1000), 33, "the child outlives its parent");
    assert!(
        w.write(&child, 0x4000_0000_0010, 5),
        "sole owner: made writable"
    );
    child.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

fn mapping_in_a_child_is_not_seen_by_the_parent<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, 0x1000, PageSize::Small, RW);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    w.map(&child, 0x2000, PageSize::Small, RW); // same last-level table
    w.unmap(&child, 0x1000);
    assert!(parent.translate(&w.mem, 0x2000).is_none());
    assert_eq!(w.read(&parent, 0x1000), 0, "still mapped in the parent");
    assert!(child.translate(&w.mem, 0x1000).is_none());
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);
}

/// Without a free 2 MiB block, a write to a shared 2 MiB page copies it
/// into 4 KiB pages: every byte is kept, the write stays private.
fn large_page_copied_as_small_pages<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, 0x4000_0000_0000, PageSize::Large, RW);
    w.write(&parent, 0x4000_0000_0008, 22);
    w.write(&parent, 0x4000_001f_f000, 23);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    w.frames.no_large = true;
    // Frames that cannot split the page copy it whole (design D1 of
    // `cow-small-pages`).
    w.frames.no_split = true;
    assert!(w.write(&child, 0x4000_0000_0010, 5));
    let t = child.translate(&w.mem, 0x4000_001f_f000).unwrap();
    assert_eq!((t.size, t.flags.is_writable()), (PageSize::Small, true));
    assert_eq!(w.read(&child, 0x4000_0000_0008), 22);
    assert_eq!(w.read(&child, 0x4000_001f_f000), 23);
    assert_eq!(w.read(&parent, 0x4000_0000_0010), 0, "private to the child");
    assert!(
        w.write(&parent, 0x4000_0000_0008, 7),
        "sole owner: writable"
    );
    assert_eq!(w.read(&child, 0x4000_0000_0008), 22);
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// A write to a shared 2 MiB page copies only the 4 KiB page written
/// (design D1 of `cow-small-pages`): the large entry becomes a table whose
/// other 511 entries still map the shared page's frames, copy-on-write,
/// each counting one reference; the source keeps its large entry.
fn large_page_split_on_write<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    w.write(&parent, LARGE + 0x8, 22);
    w.write(&parent, LARGE + 0x1f_f000, 23);
    let page = w.page(&parent, LARGE);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let live = w.frames.live();
    assert!(w.write(&child, LARGE + 0x1010, 5));
    // The two tables on the path made the child's own, the new last-level
    // table and the copy: nothing of 2 MiB.
    assert_eq!(w.frames.live(), live + 4, "two frames for the split");
    let written = child.translate(&w.mem, LARGE + 0x1010).unwrap();
    assert_eq!(
        (written.size, written.flags.is_writable()),
        (PageSize::Small, true)
    );
    assert_ne!(written.phys & !0xfff, page + 0x1000, "a private copy");
    for at in [LARGE, LARGE + 0x2000, LARGE + 0x1f_f000] {
        let t = child.translate(&w.mem, at).unwrap();
        assert_eq!(t.size, PageSize::Small);
        assert_eq!(t.phys, page + (at - LARGE), "still the shared frame");
        assert!(!t.flags.is_writable() && t.flags.contains(PageFlags::COPY_ON_WRITE));
    }
    let counts = |w: &World<F>| [0, 0x1000, 0x1f_f000].map(|at| w.frames.count(page + at));
    assert_eq!(counts(&w), [2, 1, 2], "all but the one written shared");
    assert_eq!(
        parent.translate(&w.mem, LARGE).unwrap().size,
        PageSize::Large
    );
    assert_eq!(
        w.read(&parent, LARGE + 0x1010),
        0,
        "the parent's page unchanged"
    );
    assert_eq!(w.read(&child, LARGE + 0x8), 22);
    assert_eq!(w.read(&child, LARGE + 0x1f_f000), 23);
    // A second write in the child copies its page too; the parent, still
    // sharing, splits its own large entry on its write.
    assert!(w.write(&child, LARGE + 0x1f_f000, 24));
    assert_eq!(counts(&w), [2, 1, 1]);
    assert!(w.write(&parent, LARGE + 0x8, 7));
    assert_eq!(
        parent.translate(&w.mem, LARGE).unwrap().size,
        PageSize::Small
    );
    assert_eq!(w.read(&child, LARGE + 0x8), 22);
    assert_eq!(w.read(&parent, LARGE + 0x1f_f000), 23);
    // The child alone holds the page's frames it maps after the parent
    // ends: its writes go in place, without a copy.
    parent.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(counts(&w), [1, 0, 0], "what the child still maps");
    assert!(w.write(&child, LARGE + 0x2000, 9));
    assert_eq!(
        w.page(&child, LARGE + 0x2000),
        page + 0x2000,
        "written in place"
    );
    child.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// A hierarchy that faults `PROMOTE` times in a split page, a group each
/// from the second (design D2 of `cow-groups`), gets the rest copied too
/// and the page mapped whole again, private (design D5 of
/// `cow-small-pages`); one with a part of other permissions keeps copying
/// its parts.
fn split_page_promoted_after_many_copies<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    w.map(&parent, LARGE + (2 << 20), PageSize::Large, RW);
    w.write(&parent, LARGE + 0x1f_f000, 23);
    let page = w.page(&parent, LARGE);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    // One write in each of `PROMOTE - 1` groups: the split's part, then a
    // group each.
    let group = GROUP * 0x1000;
    for i in 0..PROMOTE - 1 {
        assert!(w.write(&child, LARGE + i * group, i + 100));
    }
    let live = w.frames.live();
    let copied = 1 + (PROMOTE as usize - 2) * GROUP as usize;
    assert_eq!(
        child.translate(&w.mem, LARGE).unwrap().size,
        PageSize::Small
    );
    // Bits the CPU sets on its own (x86_64's accessed and dirty bits; no
    // flag reads them on AArch64) do not keep the page split.
    let slot = w.slot(&child, LARGE);
    let e = w.mem.read_u64(slot);
    w.mem.write_u64(slot, e | 0x60);
    assert!(w.write(&child, LARGE + (PROMOTE - 1) * group, 7));
    let t = child.translate(&w.mem, LARGE).unwrap();
    assert_eq!((t.size, t.flags.is_writable()), (PageSize::Large, true));
    assert_ne!(t.phys & !((2 << 20) - 1), page, "a private 2 MiB page");
    // The copies and the table went back, one 2 MiB page came.
    assert_eq!(w.frames.live(), live - copied - 1 + 1);
    assert_eq!(w.frames.count(page), 1, "the parent's alone");
    for i in 0..PROMOTE - 1 {
        assert_eq!(w.read(&child, LARGE + i * group), i + 100);
    }
    assert_eq!(w.read(&child, LARGE + (PROMOTE - 1) * group), 7);
    assert_eq!(w.read(&child, LARGE + 0x1f_f000), 23);
    assert_eq!(w.read(&parent, LARGE), 0, "the parent's page unchanged");
    // A part made read-only keeps the second page split.
    let second = LARGE + (2 << 20);
    assert!(w.write(&child, second, 1));
    child
        .unshare_path(
            &mut w.mem,
            &mut w.frames,
            &mut RecordingTlb::default(),
            second,
        )
        .unwrap();
    let ro = PageFlags::USER.union(PageFlags::NO_EXECUTE);
    let mut tlb = RecordingTlb::default();
    child
        .protect(&mut w.mem, &mut tlb, second + 0x1f_f000, ro)
        .unwrap();
    for i in 1..PROMOTE + 4 {
        assert!(w.write(&child, second + i * 0x1000, i));
    }
    assert_eq!(
        child.translate(&w.mem, second).unwrap().size,
        PageSize::Small
    );
    assert!(!w.write(&child, second + 0x1f_f000, 1), "still read-only");
    // Left alone with it, the copy writes the rest in place.
    parent.destroy_lower_half(&mut w.mem, &mut w.frames);
    let live = w.frames.live();
    assert!(w.write(&child, second + 0x10_0000, 9));
    assert_eq!(w.frames.live(), live, "written in place");
    assert_eq!(w.read(&child, second + 0x10_0000), 9);
    child.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// A split page kept split (`keep_split`, change `wiped-parts-stay-split`)
/// is never mapped whole again, in the hierarchy or in its fork, while its
/// writes stay its own; the other hierarchy and another page are promoted
/// as before.
fn split_page_kept_split<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let second = LARGE + (2 << 20);
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    w.map(&parent, second, PageSize::Large, RW);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let mut tlb = RecordingTlb::default();
    let mut keep = |w: &mut World<F>, pt: &PageTable<F>, at| {
        pt.keep_split(&mut w.mem, &mut w.frames, &mut tlb, at)
            .unwrap();
    };
    let live = w.frames.live();
    keep(&mut w, &child, LARGE); // whole: nothing to keep
    assert_eq!(w.frames.live(), live, "nothing made");
    for at in [LARGE, second] {
        assert!(w.write(&child, at, 1));
    }
    // Marked while a fork shares the tables: it is not kept with it.
    let other = child.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    keep(&mut w, &child, LARGE + 0x1f_f000);
    let copy = child.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    for pt in [&child, &other, &copy] {
        for at in [LARGE, second] {
            // A write a group, as a fault in each (design D2 of
            // `cow-groups`).
            for i in 0..2 * PROMOTE {
                assert!(w.write(pt, at + i * GROUP * 0x1000, i + 100));
            }
        }
    }
    let size = |w: &World<F>, pt: &PageTable<F>, at| pt.translate(&w.mem, at).unwrap().size;
    assert_eq!(size(&w, &child, LARGE), PageSize::Small);
    assert_eq!(size(&w, &copy, LARGE), PageSize::Small, "its fork's too");
    assert_eq!(size(&w, &other, LARGE), PageSize::Large);
    for pt in [&child, &other, &copy] {
        assert_eq!(size(&w, pt, second), PageSize::Large);
        assert_eq!(w.read(pt, LARGE + 3 * GROUP * 0x1000), 103);
    }
    for pt in [parent, child, other, copy] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// Physical memory a test's CPUs share.
#[derive(Clone)]
struct SharedMemory(std::rc::Rc<std::cell::RefCell<FakePhysicalMemory>>);

impl PhysicalMemory for SharedMemory {
    fn read_u64(&self, phys: u64) -> u64 {
        self.0.borrow().read_u64(phys)
    }
    fn write_u64(&mut self, phys: u64, value: u64) {
        self.0.borrow_mut().write_u64(phys, value);
    }
    fn copy(&mut self, from: u64, to: u64, len: u64) {
        self.0.borrow_mut().copy(from, to, len);
    }
}

/// Another CPU that writes 77 at physical address `at`, through its
/// translation of `virt`, just before that is flushed.
struct WrittenThrough {
    mem: SharedMemory,
    virt: u64,
    at: Option<u64>,
}

impl Tlb for WrittenThrough {
    fn flush_page(&mut self, virt: u64) {
        if virt == self.virt
            && let Some(at) = self.at.take()
        {
            self.mem.write_u64(at, 77);
        }
    }
}

/// The TLB of [`split_page_keeps_every_part`]: at each flush the entry at
/// `slot` is invalid (break-before-make).
struct Broken<F> {
    mem: SharedMemory,
    slot: u64,
    flushed: Vec<u64>,
    _f: core::marker::PhantomData<F>,
}

impl<F: EntryFormat> Tlb for Broken<F> {
    fn flush_page(&mut self, virt: u64) {
        assert!(!F::is_valid(self.mem.read_u64(self.slot)), "still mapped");
        self.flushed.push(virt);
    }
}

/// `split_page` (change `add-bun-workload`, design D6): each of the 512
/// parts has the frame, the permissions and the marks of the whole page,
/// which goes break-before-make with one flush; without a frame for the
/// table, or frames that cannot count its parts, nothing changes.
fn split_page_keeps_every_part<F: EntryFormat>() {
    let running = PageFlags::USER | PageFlags::WRITE_OR_EXEC;
    for flags in [
        RW,
        RO,
        PageFlags::USER,
        RO | PageFlags::COPY_ON_WRITE,
        WX,
        running,
        CLEAN,
        RO | PageFlags::KEPT,
    ] {
        let mut w = World::<F>::new();
        let pt = w.table();
        w.map(&pt, BIG, PageSize::Large, flags);
        let page = w.page(&pt, BIG);
        let table = [3, 2].iter().fold(pt.root(), |table, &level| {
            F::address(w.mem.read_u64(table + index(BIG, level) * 8))
        });
        let slot = table + index(BIG, 1) * 8;
        let whole = pt.leaf_or_hole(&w.mem, true, BIG).unwrap().1;
        let marks = |e| (F::is_clean(e), F::is_kept(e));
        let marked = marks(w.mem.read_u64(slot));
        let refs = w.frames.refs.len();
        for no_split in [false, true] {
            (w.frames.budget, w.frames.no_split) = (Some(usize::from(no_split)), no_split);
            let tlb = &mut RecordingTlb::default();
            let split = pt.split_page(&mut w.mem, &mut w.frames, tlb, BIG);
            assert_eq!(split, Err(MapError::OutOfFrames));
            assert_eq!(
                w.leaves(&pt),
                [(BIG, page, PageSize::Large, w.flags(&pt, BIG))]
            );
            assert_eq!(w.frames.refs.len(), refs, "nothing taken");
        }
        (w.frames.budget, w.frames.no_split) = (None, false);
        let shared = SharedMemory(std::rc::Rc::new(std::cell::RefCell::new(w.mem)));
        let mut mem = shared.clone();
        let mut tlb = Broken::<F> {
            mem: shared.clone(),
            slot,
            flushed: Vec::new(),
            _f: core::marker::PhantomData,
        };
        let inside = BIG + 7 * FRAME_SIZE + 5;
        for _ in 0..2 {
            // The second time it is split already.
            pt.split_page(&mut mem, &mut w.frames, &mut tlb, inside)
                .unwrap();
        }
        assert_eq!(tlb.flushed, [BIG]);
        let table = F::address(mem.read_u64(slot));
        for i in 0..ENTRIES {
            let at = BIG + i * FRAME_SIZE;
            let found = pt.leaf_or_hole(&mem, true, at);
            assert_eq!(found, Ok((PageSize::Small, whole)), "part {i} of {flags:?}");
            let entry = mem.read_u64(table + i * 8);
            assert_eq!(F::address(entry), page + i * FRAME_SIZE);
            assert_eq!(marks(entry), marked, "part {i} of {flags:?}");
        }
        pt.destroy_lower_half(&mut mem, &mut w.frames);
        assert_eq!(w.frames.live(), 0);
    }
}

/// A page split to change part of it is never whole again, whatever is
/// written around the part, in the cell nor in a fork; and a fork that held
/// it whole keeps it so, with its bytes (change `add-bun-workload`).
fn split_page_never_covers_a_changed_part<F: EntryFormat>() {
    for unmapped in [false, true] {
        let mut w = World::<F>::new();
        let pt = w.table();
        w.map(&pt, BIG, PageSize::Large, RW);
        let page = w.page(&pt, BIG);
        for i in 0..ENTRIES {
            w.mem.write_u64(page + i * FRAME_SIZE, i);
        }
        let before = pt.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
        let tlb = &mut RecordingTlb::default();
        pt.split_page(&mut w.mem, &mut w.frames, tlb, BIG).unwrap();
        let part = BIG + 100 * FRAME_SIZE;
        if unmapped {
            w.unmap(&pt, part);
        } else {
            pt.protect(&mut w.mem, tlb, part, RO).unwrap();
        }
        let after = pt.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
        for pt in [&pt, &after] {
            // A fault in each of twenty groups: enough to have an ordinary
            // split page whole again.
            for i in (0..ENTRIES).step_by(GROUP as usize).take(20) {
                let at = BIG + i * FRAME_SIZE;
                if at != part {
                    assert!(w.write(pt, at, 1000 + i));
                }
            }
            assert_eq!(pt.translate(&w.mem, BIG).unwrap().size, PageSize::Small);
            match (unmapped, pt.translate(&w.mem, part)) {
                (true, found) => assert!(found.is_none()),
                (false, found) => {
                    let flags = found.expect("mapped").flags;
                    assert!(!flags.is_writable() && !flags.contains(PageFlags::COPY_ON_WRITE));
                    assert!(!w.write(pt, part, 7), "read only");
                    assert_eq!(w.read(pt, part), 100);
                }
            }
        }
        assert_eq!(before.translate(&w.mem, BIG).unwrap().size, PageSize::Large);
        for i in 0..ENTRIES {
            assert_eq!(w.read(&before, BIG + i * FRAME_SIZE), i, "the fork's bytes");
        }
        assert!(w.write(&before, part, 7), "and its permissions");
        for pt in [pt, before, after] {
            pt.destroy_lower_half(&mut w.mem, &mut w.frames);
        }
        assert_eq!(w.frames.live(), 0);
    }
}

/// While a split page is copied whole, another CPU running the cell writes
/// a part that is private already: the write is in the new page.
fn promotion_keeps_writes_of_other_cpus<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    // A fault in each of `PROMOTE - 1` groups (design D2 of `cow-groups`).
    for i in 0..PROMOTE - 1 {
        assert!(w.write(&child, LARGE + i * GROUP * 0x1000, i + 100));
    }
    let part = w.page(&child, LARGE);
    let mut mem = SharedMemory(std::rc::Rc::new(std::cell::RefCell::new(w.mem)));
    let mut other = WrittenThrough {
        mem: mem.clone(),
        virt: LARGE,
        at: Some(part),
    };
    let written = LARGE + (PROMOTE - 1) * GROUP * 0x1000;
    let resolved = child.resolve_write(&mut mem, &mut w.frames, &mut other, written);
    assert_eq!(resolved, Ok(true));
    let page = child.translate(&mem, LARGE).unwrap();
    assert_eq!(page.size, PageSize::Large, "promoted");
    assert_eq!(other.at, None, "the other CPU's translation was flushed");
    assert_eq!(mem.read_u64(page.phys), 77, "its write was kept");
}

/// A 2 MiB page zeroed by one of its two holders (design D8 of
/// `add-bun-workload`): by a new whole one, by 4 KiB parts when none is
/// free, or not at all without memory, and the other reads what it did.
fn a_shared_large_page_zeroed<F: EntryFormat>() {
    let ends = [LARGE, LARGE + 0x1f_f000];
    for no_large in [false, true] {
        let mut w = World::<F>::new();
        let parent = w.table();
        w.map(&parent, LARGE, PageSize::Large, RW);
        assert!(ends.iter().all(|&at| w.write(&parent, at, at)));
        let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
        w.frames.no_large = no_large;
        if no_large {
            for budget in 0..4 {
                w.frames.budget = Some(budget);
                if w.zero(&child, LARGE).is_ok() {
                    assert!(budget > 0);
                    break;
                }
                assert!(ends.iter().all(|&at| w.read(&child, at) == at), "{budget}");
            }
            w.frames.budget = None;
        }
        for i in 0..512 {
            assert_eq!(w.zero(&child, LARGE + i * 0x1000), Ok(true));
        }
        for at in ends {
            let size = child.translate(&w.mem, at).unwrap().size;
            assert_eq!(size == PageSize::Small, no_large);
            assert_eq!((w.read(&child, at), w.read(&parent, at)), (0, at));
            assert!(w.write(&child, at, 7));
        }
        for pt in [parent, child] {
            pt.destroy_lower_half(&mut w.mem, &mut w.frames);
        }
        assert_eq!(w.frames.live(), 0);
    }
}

/// Zeroed, a clean page is no longer clean, a kept one no longer kept but
/// still read-only, and a running write-or-execute page is writing, flushed;
/// alone they keep their frames.
fn zeroed_pages_lose_their_marks<F: EntryFormat>() {
    const KEPT: PageFlags = PageFlags::USER
        .union(PageFlags::NO_EXECUTE)
        .union(PageFlags::KEPT);
    let mut w = World::<F>::new();
    let pt = w.table();
    let [clean, kept, code] = [0x40_0000, 0x40_1000, 0x40_2000];
    w.map(&pt, clean, PageSize::Small, CLEAN);
    w.map(&pt, kept, PageSize::Small, KEPT);
    w.map(&pt, code, PageSize::Small, WX);
    assert!(w.write(&pt, code, 7) && w.fetch(&pt, code));
    for at in [clean, kept, code] {
        let page = w.page(&pt, at);
        w.mem.write_u64(page + 8, 7);
        let mut tlb = RecordingTlb::default();
        let next = at + 0x1000;
        let done = pt.zero_page(&mut w.mem, &mut w.frames, &mut tlb, at, next);
        assert_eq!(done, Ok(Some(next)));
        assert_eq!((w.page(&pt, at), w.mem.read_u64(page + 8)), (page, 0));
        assert_eq!(!tlb.flushed.is_empty(), at == code, "{at:#x}");
        let entry = w.mem.read_u64(w.slot(&pt, at));
        assert!(!F::is_clean(entry) && !F::is_kept(entry));
        assert_eq!(w.flags(&pt, at).is_writable(), at != kept);
        assert!(!w.flags(&pt, at).is_executable());
    }
    pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0);
}

/// What reads zero already is left as it is, of any size and with any mark:
/// a holder that shares its tables and pages takes no frame, splits nothing
/// and flushes nothing (design D8 of `add-bun-workload`). A word written in
/// what the call covers takes one page, beside it none.
fn zero_pages_stay_shared<F: EntryFormat>() {
    let small = LARGE + (2 << 20);
    let end = small + 0x3000;
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    for (i, flags) in [RW, CLEAN, WX].into_iter().enumerate() {
        w.map(&parent, small + i as u64 * 0x1000, PageSize::Small, flags);
    }
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let held = w.frames.live();
    let zero = |w: &mut World<F>, from: u64| {
        let (mut at, mut tlb) = (from, RecordingTlb::default());
        while at < end {
            let next = child.zero_page(&mut w.mem, &mut w.frames, &mut tlb, at, end);
            at = next.unwrap().expect("mapped");
        }
        tlb.flushed.len()
    };
    let slots = [LARGE, small, small + 0x1000, small + 0x2000];
    let entries = |w: &World<F>| slots.map(|at| w.mem.read_u64(w.slot(&child, at)));
    let was = entries(&w);
    for from in [LARGE, LARGE + 0x5000] {
        assert_eq!((zero(&mut w, from), w.frames.live()), (0, held));
    }
    assert_eq!(entries(&w), was);
    // Beside the part covered.
    let page = w.page(&parent, LARGE);
    w.mem.write_u64(page, 7);
    assert_eq!((zero(&mut w, LARGE + 0x5000), w.frames.live()), (0, held));
    // In it, in the last word.
    w.mem.write_u64(page + 0x1f_fff8, 7);
    assert!(zero(&mut w, LARGE + 0x5000) > 0);
    assert_eq!(w.read(&child, LARGE + 0x1f_fff8), 0);
    assert_eq!(w.read(&parent, LARGE + 0x1f_fff8), 7);
    assert_eq!((w.read(&child, LARGE), w.page(&child, LARGE)), (7, page));
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);
}

#[test]
fn zeroed_pages_in_both_formats() {
    zero_pages_stay_shared::<Aarch64>();
    zero_pages_stay_shared::<X86_64>();
    a_shared_large_page_zeroed::<Aarch64>();
    a_shared_large_page_zeroed::<X86_64>();
    zeroed_pages_lose_their_marks::<Aarch64>();
    zeroed_pages_lose_their_marks::<X86_64>();
}

/// Counts the frames asked whether they are zero.
struct Looked<'a>(&'a mut FakePhysicalMemory, std::cell::Cell<u64>);

impl PhysicalMemory for Looked<'_> {
    fn read_u64(&self, phys: u64) -> u64 {
        self.0.read_u64(phys)
    }
    fn write_u64(&mut self, phys: u64, value: u64) {
        self.0.write_u64(phys, value);
    }
    fn is_zero_frame(&self, frame: u64) -> bool {
        self.1.set(self.1.get() + 1);
        self.0.is_zero_frame(frame)
    }
}

/// [`PageTable::mark_zeros`] marks the zero pages of anonymous memory, 2
/// MiB of them at most a step, and no other; a fork has the marks, and
/// [`PageTable::zero_page`] reads none of those pages (spec
/// `linux-abi`, "Advice on memory known to be zero").
#[test]
fn marked_pages_are_not_read() {
    let small = LARGE + (2 << 20);
    let end = small + 0x4000;
    let mut w = World::<X86_64>::new();
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    for (i, flags) in [RW, CLEAN, WX, RW].into_iter().enumerate() {
        w.map(&parent, small + i as u64 * 0x1000, PageSize::Small, flags);
    }
    w.map_file(&parent, end, PageSize::Small, RW);
    w.map(&parent, end + 0x1000, PageSize::Small, RO);
    assert!(w.write(&parent, small + 0x3ff8, 7));
    // Shared already, as while copies are made.
    let early = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let held = w.frames.live();
    let mut mem = Looked(&mut w.mem, 0.into());
    let mut steps = 0;
    let mut at = Some(0);
    while let Some(from) = at {
        mem.1.set(0);
        at = parent.mark_zeros(&mut mem, from);
        assert!(mem.1.get() <= 512, "{} frames in a step", mem.1.get());
        steps += 1;
    }
    assert!(steps > 1, "the large page takes a step alone");
    let zeros = vec![LARGE, small, small + 0x1000];
    let late = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    assert_eq!(w.frames.live(), held + 1, "its root");
    for pt in [&parent, &early, &late] {
        assert_eq!(marked(&w, pt), zeros);
        let mut mem = Looked(&mut w.mem, 0.into());
        let (mut at, mut tlb) = (LARGE + 0x5000, RecordingTlb::default());
        while at < small + 0x2000 {
            let next = pt.zero_page(&mut mem, &mut w.frames, &mut tlb, at, small + 0x2000);
            at = next.unwrap().expect("mapped");
        }
        assert_eq!(mem.1.get(), 0);
    }
    // A write takes the mark, of the part written alone in a page split.
    assert!(w.write(&late, LARGE + 0x1008, 9) && w.write(&late, small + 0x1008, 9));
    let left = marked(&w, &late);
    assert_eq!((left.len(), left.contains(&(LARGE + 0x1000))), (512, false));
    assert_eq!(marked(&w, &early), zeros);
    // The advice after it reads and zeroes: never the bytes written.
    for (at, end) in [(LARGE, small), (small + 0x1000, small + 0x2000)] {
        let mut at = at;
        while at < end {
            let tlb = &mut RecordingTlb::default();
            let next = late.zero_page(&mut w.mem, &mut w.frames, tlb, at, end);
            at = next.unwrap().expect("mapped");
        }
    }
    assert_eq!(
        (w.read(&late, LARGE + 0x1008), w.read(&late, small + 0x1008)),
        (0, 0)
    );
    for pt in [parent, early, late] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);
}

/// Where AArch64 has no bit for it, nothing is marked or read.
#[test]
fn nothing_is_marked_without_a_bit() {
    let mut w = World::<Aarch64>::new();
    let pt = w.table();
    w.map(&pt, LARGE, PageSize::Small, RW);
    let was = w.mem.read_u64(w.slot(&pt, LARGE));
    let mut mem = Looked(&mut w.mem, 0.into());
    assert_eq!(pt.mark_zeros(&mut mem, 0), None);
    assert_eq!(mem.1.get(), 0);
    assert_eq!(w.mem.read_u64(w.slot(&pt, LARGE)), was);
}

/// What [`marks_model`] does to one of up to four cells.
#[derive(Debug, Clone)]
enum MarkOp {
    Write(usize, u64, u64),
    /// Zeros so many pages from one on.
    Zero(usize, u64, u64),
    /// One step of the marking, from so many pages on.
    Mark(usize, u64),
    Split(usize),
    Fork(usize),
    Copy(usize),
    RoundTrip(usize),
    Destroy(usize),
}

/// Two 2 MiB pages of anonymous memory and 64 small ones, written, given
/// back, marked, shared, split, joined, copied whole and parked in any
/// order: every page reads what its cell last wrote, or zero if it was given
/// back since, and one with the mark is zero in every byte.
fn marks_model(ops: &[MarkOp]) {
    const SMALL_FROM: u64 = LARGE + (4 << 20);
    // Few enough to meet again, enough of one page to join it.
    let page = |p: u64| match p {
        0..48 => LARGE + p * 0x1000,
        48..64 => LARGE + (2 << 20) + (p - 48) * 0x1_1000,
        _ => SMALL_FROM + (p - 64) * 0x1000,
    };
    let mut w = World::<X86_64>::new();
    let kernel = w.table();
    let first = w.table();
    for at in [LARGE, LARGE + (2 << 20)] {
        w.map(&first, at, PageSize::Large, RW);
    }
    for p in 64..128 {
        w.map(&first, page(p), PageSize::Small, RW);
    }
    let mut cells = vec![(first, BTreeMap::<u64, u64>::new())];
    for op in ops {
        let n = cells.len();
        match *op {
            MarkOp::Write(c, p, v) if c < n => {
                assert!(w.write(&cells[c].0, page(p) + v % 512 * 8, v));
                // One word a page: the others go back to zero.
                let old = cells[c].1.insert(p, v);
                if let Some(old) = old.filter(|old| old % 512 != v % 512) {
                    assert!(w.write(&cells[c].0, page(p) + old % 512 * 8, 0));
                }
            }
            MarkOp::Zero(c, p, len) if c < n => {
                let pt = PageTable::<X86_64>::from_root(cells[c].0.root());
                let (mut at, end) = (page(p), page(p) + len * 0x1000);
                while at < end {
                    let tlb = &mut RecordingTlb::default();
                    let next = pt.zero_page(&mut w.mem, &mut w.frames, tlb, at, end);
                    at = next.unwrap().unwrap_or(end);
                }
                let gone = page(p)..end;
                cells[c].1.retain(|&p, _| !gone.contains(&page(p)));
            }
            MarkOp::Mark(c, p) if c < n => {
                cells[c].0.mark_zeros(&mut w.mem, page(p));
            }
            MarkOp::Split(c) if c < n => {
                let tlb = &mut RecordingTlb::default();
                (cells[c].0.split_page(&mut w.mem, &mut w.frames, tlb, LARGE)).unwrap();
            }
            MarkOp::Fork(c) if c < n && n < 4 => {
                let child = cells[c].0.fork_lower_half(&mut w.mem, &mut w.frames);
                let model = cells[c].1.clone();
                cells.push((child.unwrap(), model));
            }
            MarkOp::Copy(c) if c < n && n < 4 => {
                let (mem, frames) = (&mut w.mem, &mut w.frames);
                let copy = cells[c].0.copy_lower_half(mem, frames, &mut |_| false);
                let model = cells[c].1.clone();
                cells.push((copy.unwrap(), model));
            }
            MarkOp::RoundTrip(c) if c < n => {
                let pt = PageTable::from_root(cells[c].0.root());
                cells[c].0 = round_trip(&mut w, pt, &kernel);
            }
            MarkOp::Destroy(c) if c < n && n > 1 => {
                cells
                    .remove(c)
                    .0
                    .destroy_lower_half(&mut w.mem, &mut w.frames);
            }
            _ => {}
        }
        for (pt, model) in &cells {
            assert_marked_pages_zero(&w, pt, op);
            for p in 0..128 {
                let t = pt.translate(&w.mem, page(p)).unwrap();
                match model.get(&p) {
                    Some(&v) => assert_eq!(w.mem.read_u64(t.phys + v % 512 * 8), v, "{op:?}"),
                    None => assert!(w.mem.is_zero_frame(t.phys), "page {p} after {op:?}"),
                }
            }
        }
    }
    for (pt, _) in cells {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    kernel.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0, "leaked frames");
}

fn mark_op() -> impl Strategy<Value = MarkOp> {
    let page = || prop_oneof![0u64..48, 0u64..128];
    prop_oneof![
        8 => (0..4usize, page(), 1..5000u64).prop_map(|(c, p, v)| MarkOp::Write(c, p, v)),
        4 => (0..4usize, page(), prop_oneof![1u64..20, Just(512), Just(1088)])
            .prop_map(|(c, p, len)| MarkOp::Zero(c, p, len)),
        4 => (0..4usize, prop_oneof![Just(0u64), page()]).prop_map(|(c, p)| MarkOp::Mark(c, p)),
        1 => (0..4usize).prop_map(MarkOp::Split),
        3 => (0..4usize).prop_map(MarkOp::Fork),
        1 => (0..4usize).prop_map(MarkOp::Copy),
        1 => (0..4usize).prop_map(MarkOp::RoundTrip),
        1 => (0..4usize).prop_map(MarkOp::Destroy),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn marked_pages_read_zero(ops in proptest::collection::vec(mark_op(), 1..80)) {
        marks_model(&ops);
    }
}

/// A split page of a file, one part of it replaced by anonymous memory,
/// is never made whole again, however many parts are written: a whole page
/// has one mark. The part stays unmarked, and the others marked. So do the
/// parts of a page split by the first write after a tracked save.
fn parts_with_and_without_a_file_never_join<F: EntryFormat>() {
    let file = |w: &World<F>, pt: &PageTable<F>, at| {
        let t = pt.translate(&w.mem, at).unwrap();
        (t.size, pt.is_file(&w.mem, at))
    };
    for replaced in [false, true] {
        let mut w = World::<F>::new();
        let parent = w.table();
        w.map_file(&parent, LARGE, PageSize::Large, RW);
        let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
        assert!(w.write(&child, LARGE, 1));
        let part = LARGE + 0x1f_f000;
        if replaced {
            w.unmap(&child, part);
            w.map(&child, part, PageSize::Small, RW);
        }
        for i in 1..PROMOTE + 2 {
            assert!(w.write(&child, LARGE + i * GROUP * 0x1000, i));
        }
        let (size, marked) = match replaced {
            true => (PageSize::Small, false),
            false => (PageSize::Large, true),
        };
        assert_eq!(file(&w, &child, part), (size, marked));
        assert_eq!(file(&w, &child, LARGE), (size, true));
        for pt in [parent, child] {
            pt.destroy_lower_half(&mut w.mem, &mut w.frames);
        }
        assert_eq!(w.frames.live(), 0);
    }
    let mut w = World::<F>::new();
    let pt = w.table();
    w.map_file(&pt, LARGE, PageSize::Large, CLEAN);
    assert!(w.write(&pt, LARGE, 1));
    for at in [LARGE, LARGE + 0x1000] {
        assert_eq!(file(&w, &pt, at), (PageSize::Small, true));
    }
    pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0);
}

#[test]
fn parts_with_and_without_a_file_never_join_in_both_formats() {
    parts_with_and_without_a_file_never_join::<Aarch64>();
    parts_with_and_without_a_file_never_join::<X86_64>();
}

/// A split page is forked, parked and unparked, held as a snapshot holds
/// its pages, and its 4 KiB pages unmapped one by one: every write stays
/// private, and the page goes back with its last reference.
fn split_page_forked_parked_and_unmapped<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let kernel = w.table();
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    w.write(&parent, LARGE + 0x3000, 3);
    let page = w.page(&parent, LARGE);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    assert!(w.write(&child, LARGE, 1));
    // A fork of the split range shares its table, then copies it on a write.
    let grandchild = child.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    assert!(w.write(&grandchild, LARGE + 0x3000, 33));
    // Each part counts its own holders, the parent's whole page one; the
    // grandchild's write copied its group (parts 0 to 7, design D1 of
    // `cow-groups`), and part 8 is in the next.
    let counts = [0, 0x3000, 0x8000].map(|at| w.frames.count(page + at));
    assert_eq!(counts, [1, 2, 3]);
    assert_eq!(w.read(&child, LARGE + 0x3000), 3);
    assert_eq!(w.read(&parent, LARGE + 0x3000), 3);
    assert_eq!(w.read(&grandchild, LARGE), 1, "the child's copy, shared");
    let grandchild = round_trip(&mut w, grandchild, &kernel);
    assert_eq!(w.read(&grandchild, LARGE + 0x3000), 33);
    // Held through one of its frames, as a snapshot refers to it.
    child.unshare_tables(&mut w.mem, &mut w.frames).unwrap();
    assert!(w.frames.is_shared(page + 0x8000, PageSize::Small));
    w.frames.share(page + 0x8000, PageSize::Small);
    for at in (LARGE..LARGE + (2 << 20)).step_by(0x1000) {
        w.unmap(&child, at);
    }
    assert!(child.translate(&w.mem, LARGE).is_none());
    for pt in [parent, grandchild, kernel] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    let held = |at: &u64| w.frames.count(*at) > 0;
    let left: Vec<u64> = Counted::parts(page).filter(held).collect();
    assert_eq!(left, [page + 0x8000], "the hold alone");
    w.frames.free(page + 0x8000, PageSize::Small);
    child.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// The parts of a split page nobody maps go back while others are held,
/// as soon as the last mapping of the whole page is gone.
fn parts_of_a_split_page_come_back_one_by_one<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    w.write(&parent, LARGE + 0x20_0000 - 0x1000, 7);
    let page = w.page(&parent, LARGE);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    assert!(w.write(&child, LARGE, 1));
    for i in 1..256 {
        w.unmap(&child, LARGE + i * 0x1000);
    }
    let left = |w: &World<F>| {
        Counted::parts(page)
            .filter(|&p| w.frames.count(p) > 0)
            .count()
    };
    assert_eq!(left(&w), 512, "the parent maps the whole page");
    parent.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(left(&w), 256, "what the child still maps");
    assert_eq!(w.read(&child, LARGE + 0x20_0000 - 0x1000), 7);
    child.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// The last cell to map a split page whole splits its own mapping too, and
/// writes the part only it holds in place.
fn the_last_whole_mapping_is_split_in_place<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    let page = w.page(&parent, LARGE);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    assert!(w.write(&child, LARGE, 1));
    assert!(w.write(&parent, LARGE, 2));
    assert_eq!(w.page(&parent, LARGE), page, "the part it alone holds");
    assert!(w.write(&parent, LARGE + 0x1000, 3));
    assert_ne!(w.page(&parent, LARGE + 0x1000), page + 0x1000);
    assert_eq!(w.read(&child, LARGE), 1);
    child.destroy_lower_half(&mut w.mem, &mut w.frames);
    let live = w.frames.live();
    assert!(w.write(&parent, LARGE + 0x5000, 5));
    assert_eq!(w.frames.live(), live, "written in place");
    parent.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// A page copied for a write replaces the shared one break-before-make:
/// its entry is flushed once, between the two; a page made writable in
/// place (its last owner) is left for the caller to flush.
fn copies_are_break_before_make<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, 0x1000, PageSize::Small, RW);
    w.map(&parent, 0x3000, PageSize::Small, RW);
    w.map(&parent, 0x4000_0000_0000, PageSize::Large, RW);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    for (virt, page) in [(0x1008, 0x1000), (0x4000_0000_1000, 0x4000_0000_0000)] {
        let mut tlb = RecordingTlb::default();
        assert_eq!(
            child.resolve_write(&mut w.mem, &mut w.frames, &mut tlb, virt),
            Ok(true)
        );
        assert_eq!(tlb.flushed, [page], "one flush between the entries");
    }
    parent.destroy_lower_half(&mut w.mem, &mut w.frames);
    let mut tlb = RecordingTlb::default();
    let before = child.translate(&w.mem, 0x3000).unwrap().phys;
    assert_eq!(
        child.resolve_write(&mut w.mem, &mut w.frames, &mut tlb, 0x3000),
        Ok(true)
    );
    assert_eq!(child.translate(&w.mem, 0x3000).unwrap().phys, before);
    assert!(tlb.flushed.is_empty(), "made writable in place");
    child.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// A page counts once however many hierarchies map it, and one that no
/// other maps any more is this one's own again.
fn shared_and_own_bytes<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let source = w.table();
    for page in 1..=6 {
        w.map(&source, page * 0x1000, PageSize::Small, RO);
    }
    w.map(&source, 0x7000, PageSize::Small, RW);
    let tables = source.lower_half_tables(&w.mem) as u64 * 0x1000;
    let bytes =
        |w: &World<F>| source.shared_and_own(&w.mem, |phys, size| w.frames.is_shared(phys, size));
    assert_eq!(bytes(&w), (0, tables + 7 * 0x1000));
    let clones = [(); 2].map(|()| {
        source
            .clone_lower_half(&mut w.mem, &mut w.frames, 0..LOWER_HALF_END)
            .unwrap()
    });
    assert_eq!(bytes(&w), (6 * 0x1000, tables + 0x1000));
    // Both leave all but one page.
    for pt in &clones {
        for page in 2..=6 {
            let tlb = &mut RecordingTlb::default();
            let (phys, size) = pt.unmap(&mut w.mem, tlb, page * 0x1000).unwrap();
            w.frames.free(phys, size);
        }
    }
    assert_eq!(bytes(&w), (0x1000, tables + 6 * 0x1000));
    for pt in clones {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(bytes(&w), (0, tables + 7 * 0x1000));
    source.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0);
}

/// A clone (design D2 of `add-image-cache`) has tables of its own, shares
/// read-only pages and starts with a private copy of every writable one:
/// neither side sees the other's writes, and the source is not changed.
fn clone_shares_read_only_pages_and_copies_the_rest<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let source = w.table();
    w.map(&source, 0x40_0000, PageSize::Small, RO);
    w.map(&source, 0x60_0000, PageSize::Small, RW);
    w.map(&source, 0x4000_0000_0000, PageSize::Large, RW);
    w.write(&source, 0x60_0000, 11);
    w.write(&source, 0x4000_0000_0008, 22);
    let ro = w.page(&source, 0x40_0000);
    w.mem.write_u64(ro, 33);
    let before = w.frames.live();
    let tables = source.lower_half_tables(&w.mem);
    let source_leaves = w.leaves(&source);

    let copy = source
        .clone_lower_half(&mut w.mem, &mut w.frames, 0..LOWER_HALF_END)
        .unwrap();
    assert_eq!(w.leaves(&source), source_leaves, "the source is only read");
    assert_eq!(copy.lower_half_tables(&w.mem), tables);
    assert_eq!(
        w.frames.live(),
        before + tables + 2,
        "own tables and the two writable pages, nothing else"
    );
    assert_eq!(w.page(&copy, 0x40_0000), ro, "read-only: shared");
    assert_eq!(w.read(&copy, 0x40_0000), 33);
    assert!(!w.write(&copy, 0x40_0000, 1), "and still read-only");
    for (at, value) in [(0x60_0000, 11), (0x4000_0000_0008, 22)] {
        assert_ne!(w.page(&copy, at), w.page(&source, at));
        assert_eq!(w.read(&copy, at), value, "a private copy");
        assert!(w.flags(&copy, at).is_writable(), "writable at once");
    }
    assert!(w.write(&copy, 0x60_0000, 44));
    assert!(w.write(&source, 0x4000_0000_0008, 55));
    assert_eq!(
        (w.read(&source, 0x60_0000), w.read(&copy, 0x60_0000)),
        (11, 44)
    );
    assert_eq!(w.read(&copy, 0x4000_0000_0008), 22);
    w.map(&copy, 0x7f00_0000_0000, PageSize::Small, RW);
    assert!(source.translate(&w.mem, 0x7f00_0000_0000).is_none());

    source.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.read(&copy, 0x40_0000), 33, "the copy outlives its source");
    copy.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0, "every frame returned once");

    // Out of frames halfway: everything taken is given back.
    let source = w.table();
    w.map(&source, 0x40_0000, PageSize::Small, RO);
    w.map(&source, 0x4000_0000_0000, PageSize::Large, RW);
    let before = w.frames.live();
    w.frames.no_large = true;
    assert_eq!(
        source
            .clone_lower_half(&mut w.mem, &mut w.frames, 0..LOWER_HALF_END)
            .err(),
        Some(MapError::OutOfFrames)
    );
    assert_eq!(w.frames.live(), before);
    assert!(
        !w.frames
            .is_shared(w.page(&source, 0x40_0000), PageSize::Small)
    );
    source.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0);
}

/// A full copy (design D21 of `add-cell-hierarchy`) shares only the
/// read-only pages it is told to, whatever the source shares with others:
/// every other page is a private copy with the same bytes and permissions,
/// and its writes take no frame. `shares` sees what another hierarchy can
/// still reach.
fn full_copy_shares_only_kept_pages<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, 0x40_0000, PageSize::Small, RO);
    w.map(&parent, 0x41_0000, PageSize::Small, RO);
    w.map(&parent, 0x60_0000, PageSize::Small, WX);
    w.map(&parent, 0x4000_0000_0000, PageSize::Large, RW);
    for (at, value) in [(0x40_0000, 1), (0x41_0000, 2)] {
        let page = w.page(&parent, at);
        w.mem.write_u64(page, value);
    }
    w.write(&parent, 0x60_0000, 3);
    w.write(&parent, 0x4000_0000_0008, 4);
    let public = w.page(&parent, 0x40_0000);
    let mut skip = |p| p == public;
    assert!(!parent.shares(&w.mem, &w.frames, &mut skip), "alone");
    // The source shares its tables and pages with a fork.
    let source = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    assert!(source.shares(&w.mem, &w.frames, &mut skip), "with the fork");
    let needs = source.copy_needs(&w.mem, &w.frames, &mut skip);
    let source_leaves = w.leaves(&source);
    let live = w.frames.live();

    let copy = source
        .copy_lower_half(&mut w.mem, &mut w.frames, &mut |p| p == public)
        .unwrap();
    assert_eq!(w.leaves(&source), source_leaves, "the source is only read");
    let pages = w.leaves(&copy);
    assert_eq!(
        w.frames.live(),
        live + copy.lower_half_tables(&w.mem) + 3,
        "own tables and every page but the public one"
    );
    // A 2 MiB page, one allocation here, is its frames and a table.
    let large = pages.iter().filter(|p| p.2 == PageSize::Large).count();
    let took = (w.frames.live() - live + large * ENTRIES as usize) as u64;
    let large = large as u64;
    assert!(large > 0);
    assert_eq!(needs, (true, took, large));
    let alone = copy.copy_needs(&w.mem, &w.frames, &mut skip);
    assert_eq!(alone, (false, took, large), "nothing shared");
    for ((virt, phys, size, flags), source) in pages.iter().zip(&source_leaves) {
        assert_eq!(
            (*virt, *size, *flags),
            (source.0, source.2, source.3),
            "{virt:#x}"
        );
        assert_eq!(*phys == source.1, *virt == 0x40_0000, "{virt:#x}");
    }
    for (at, value) in [
        (0x40_0000, 1),
        (0x41_0000, 2),
        (0x60_0000, 3),
        (0x4000_0000_0008, 4),
    ] {
        assert_eq!(w.read(&copy, at), value, "{at:#x}");
    }
    assert!(
        !copy.shares(&w.mem, &w.frames, &mut skip),
        "only the public page"
    );
    let live = w.frames.live();
    assert!(w.write(&copy, 0x60_0000, 5) && w.write(&copy, 0x4000_0000_0008, 6));
    assert_eq!(w.frames.live(), live, "its pages are its own: no copy");
    assert_eq!(w.read(&source, 0x60_0000), 3, "the source keeps its bytes");
    assert!(!w.write(&copy, 0x41_0000, 7), "read-only stays read-only");

    parent.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert!(
        !source.shares(&w.mem, &w.frames, &mut skip),
        "the fork ended"
    );
    assert!(
        source.shares(&w.mem, &w.frames, &mut |_| false),
        "the public page"
    );
    for pt in [source, copy] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0, "every frame returned once");

    // Kept pages: one the source cannot write in place (behind its fork's
    // shared tables) is shared copy-on-write; one it writes in place is
    // its own alone, so copied whatever `keep` says.
    let parent = w.table();
    w.map(&parent, 0x60_0000, PageSize::Small, RW);
    w.map(&parent, 0x70_0000, PageSize::Small, RW);
    w.write(&parent, 0x60_0000, 9);
    let (kept, own) = (w.page(&parent, 0x60_0000), w.page(&parent, 0x70_0000));
    let behind = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let copy = behind
        .copy_lower_half(&mut w.mem, &mut w.frames, &mut |p| p == kept)
        .unwrap();
    assert_eq!(w.page(&copy, 0x60_0000), kept, "shared");
    let flags = w.flags(&copy, 0x60_0000);
    assert!(!flags.is_writable() && flags.contains(PageFlags::COPY_ON_WRITE));
    assert!(w.write(&copy, 0x60_0000, 10));
    assert_ne!(w.page(&copy, 0x60_0000), kept, "its write copied");
    assert_eq!(w.read(&behind, 0x60_0000), 9);
    let alone = w.table();
    w.map(&alone, 0x70_0000, PageSize::Small, RW);
    let mine = w.page(&alone, 0x70_0000);
    let copy2 = alone
        .copy_lower_half(&mut w.mem, &mut w.frames, &mut |p| p == mine || p == own)
        .unwrap();
    assert_ne!(w.page(&copy2, 0x70_0000), mine, "written in place: copied");
    for pt in [parent, behind, copy, alone, copy2] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);

    // A page two page tables share is marked copy-on-write in both.
    for size in [PageSize::Small, PageSize::Large] {
        let source = w.table();
        w.map(&source, 0x4000_0000_0000, size, RW);
        w.write(&source, 0x4000_0000_0000, 1);
        let fork = source.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
        let copy = source
            .copy_lower_half(&mut w.mem, &mut w.frames, &mut |_| true)
            .unwrap();
        source.destroy_lower_half(&mut w.mem, &mut w.frames);
        assert!(w.write(&fork, 0x4000_0000_0000, 2));
        assert_eq!(w.read(&copy, 0x4000_0000_0000), 1, "{size:?}");
        for pt in [copy, fork] {
            pt.destroy_lower_half(&mut w.mem, &mut w.frames);
        }
        assert_eq!(w.frames.live(), 0);

        // And one page lent.
        let source = w.table();
        w.map(&source, 0x4000_0000_0000, size, RW);
        w.write(&source, 0x4000_0000_0000, 1);
        let fork = source.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
        let (mem, frames) = (&mut w.mem, &mut w.frames);
        let page = source
            .share_page(mem, frames, 0x4000_0000_0000, size)
            .unwrap();
        assert_eq!(
            source.share_page(mem, frames, 0x1000, size),
            None,
            "no page"
        );
        source.destroy_lower_half(mem, frames);
        assert!(w.write(&fork, 0x4000_0000_0000, 2));
        assert_eq!(w.mem.read_u64(page), 1, "{size:?} lent");
        w.frames.free(page, size);
        fork.destroy_lower_half(&mut w.mem, &mut w.frames);
        assert_eq!(w.frames.live(), 0);
    }

    // No 2 MiB block: the large page comes as 4 KiB pages.
    let source = w.table();
    w.map(&source, 0x4000_0000_0000, PageSize::Large, RW);
    w.write(&source, 0x4000_0000_1008, 8);
    w.frames.no_large = true;
    let copy = source
        .copy_lower_half(&mut w.mem, &mut w.frames, &mut |_| true)
        .unwrap();
    w.frames.no_large = false;
    assert_eq!(w.read(&copy, 0x4000_0000_1008), 8);
    assert_eq!(w.leaves(&copy).len(), 512);
    for pt in [source, copy] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);
}

/// After `unshare_tables`, a child forked from a parent has tables of its
/// own, every page it shares counts its reference and is write-protected in
/// both, and nothing was copied but tables.
fn unshare_tables_leaves_pages_shared<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, 0x1000, PageSize::Small, RW);
    w.map(&parent, 0x40_0000, PageSize::Small, RO);
    w.map(&parent, 0x4000_0000_0000, PageSize::Large, RW);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let pages = |w: &World<F>, pt| w.leaves(pt).iter().map(|l| l.1).collect::<Vec<_>>();
    let (before, live) = (pages(&w, &parent), w.frames.live());
    child.unshare_tables(&mut w.mem, &mut w.frames).unwrap();
    assert_eq!(pages(&w, &child), before, "no page copied");
    assert_eq!(
        w.frames.live(),
        live + child.lower_half_tables(&w.mem) - 1,
        "a copy of each table below its root, and nothing else"
    );
    for (_, page, size, _) in w.leaves(&parent) {
        assert!(w.frames.is_shared(page, size), "{page:#x} counts both");
    }
    for pt in [&parent, &child] {
        assert!(!w.flags(pt, 0x1000).is_writable());
        assert!(!w.flags(pt, 0x4000_0000_0000).is_writable());
    }
    assert!(w.write(&child, 0x1000, 7) && w.write(&parent, 0x1000, 8));
    assert_eq!((w.read(&child, 0x1000), w.read(&parent, 0x1000)), (7, 8));
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0);
}

#[test]
fn fork_aarch64() {
    shared_and_own_bytes::<Aarch64>();
    clone_shares_read_only_pages_and_copies_the_rest::<Aarch64>();
    fork_shares_everything_and_writes_stay_private::<Aarch64>();
    mapping_in_a_child_is_not_seen_by_the_parent::<Aarch64>();
    large_page_copied_as_small_pages::<Aarch64>();
    large_page_split_on_write::<Aarch64>();
    split_page_forked_parked_and_unmapped::<Aarch64>();
    parts_of_a_split_page_come_back_one_by_one::<Aarch64>();
    the_last_whole_mapping_is_split_in_place::<Aarch64>();
    split_page_promoted_after_many_copies::<Aarch64>();
    split_page_kept_split::<Aarch64>();
    split_page_keeps_every_part::<Aarch64>();
    split_page_never_covers_a_changed_part::<Aarch64>();
    promotion_keeps_writes_of_other_cpus::<Aarch64>();
    copies_are_break_before_make::<Aarch64>();
    unshare_tables_leaves_pages_shared::<Aarch64>();
    full_copy_shares_only_kept_pages::<Aarch64>();
}

#[test]
fn fork_x86_64() {
    shared_and_own_bytes::<X86_64>();
    clone_shares_read_only_pages_and_copies_the_rest::<X86_64>();
    fork_shares_everything_and_writes_stay_private::<X86_64>();
    mapping_in_a_child_is_not_seen_by_the_parent::<X86_64>();
    large_page_copied_as_small_pages::<X86_64>();
    large_page_split_on_write::<X86_64>();
    split_page_forked_parked_and_unmapped::<X86_64>();
    parts_of_a_split_page_come_back_one_by_one::<X86_64>();
    the_last_whole_mapping_is_split_in_place::<X86_64>();
    split_page_promoted_after_many_copies::<X86_64>();
    split_page_kept_split::<X86_64>();
    split_page_keeps_every_part::<X86_64>();
    split_page_never_covers_a_changed_part::<X86_64>();
    promotion_keeps_writes_of_other_cpus::<X86_64>();
    copies_are_break_before_make::<X86_64>();
    unshare_tables_leaves_pages_shared::<X86_64>();
    full_copy_shares_only_kept_pages::<X86_64>();
}

/// A template's 2 MiB page at [`LARGE`], its first `parts` 4 KiB parts
/// holding `i + 1`, and a fork of it that wrote part 1 (`50`): split,
/// that part alone its own (design D1 of `cow-groups`).
fn forked_split<F: EntryFormat>(w: &mut World<F>, parts: u64) -> (PageTable<F>, PageTable<F>, u64) {
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    for i in 0..parts {
        w.write(&parent, LARGE + i * FRAME_SIZE, i + 1);
    }
    let page = w.page(&parent, LARGE);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let live = w.frames.live();
    assert!(w.write(&child, LARGE + FRAME_SIZE, 50));
    assert_eq!(w.frames.live(), live + 4, "the first write takes 4 frames");
    (parent, child, page)
}

/// Resolves a write to part `i` of [`LARGE`] in `pt` through `tlb`, then
/// writes `value` there.
fn write_part<F: EntryFormat>(
    w: &mut World<F>,
    pt: &PageTable<F>,
    i: u64,
    value: u64,
    tlb: &mut RecordingTlb,
) {
    let at = LARGE + i * FRAME_SIZE;
    assert_eq!(
        pt.resolve_write(&mut w.mem, &mut w.frames, tlb, at),
        Ok(true)
    );
    let t = pt.translate(&w.mem, at).unwrap();
    assert!(t.flags.is_writable());
    w.mem.write_u64(t.phys & !7, value);
}

/// Whether part `i` of [`LARGE`] in `pt` maps the template's own frame,
/// copy-on-write.
fn shares<F: EntryFormat>(w: &World<F>, pt: &PageTable<F>, page: u64, i: u64) -> bool {
    let t = pt.translate(&w.mem, LARGE + i * FRAME_SIZE).unwrap();
    t.phys & !0xfff == page + i * FRAME_SIZE
        && !t.flags.is_writable()
        && t.flags.contains(PageFlags::COPY_ON_WRITE)
}

/// The second write to a split page copies the other parts of its group,
/// one frame each, flushed together with the part written; the parts of
/// other groups stay shared, and the template's page is unchanged (design
/// D1 and D6 of `cow-groups`).
fn a_second_write_copies_its_group<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let (parent, child, page) = forked_split(&mut w, 2 * GROUP);
    let live = w.frames.live();
    let mut tlb = RecordingTlb::default();
    write_part(&mut w, &child, 2, 60, &mut tlb);
    assert_eq!(w.frames.live(), live + GROUP as usize - 1);
    tlb.flushed.sort_unstable();
    let parts: Vec<u64> = (0..GROUP)
        .filter(|&i| i != 1)
        .map(|i| LARGE + i * FRAME_SIZE)
        .collect();
    assert_eq!(tlb.flushed, parts, "the parts copied, written one included");
    for i in 0..GROUP {
        let t = child.translate(&w.mem, LARGE + i * FRAME_SIZE).unwrap();
        assert!(t.flags.is_writable() && t.phys & !0xfff != page + i * FRAME_SIZE);
        let want = match i {
            1 => 50,
            2 => 60,
            _ => i + 1,
        };
        assert_eq!(w.read(&child, LARGE + i * FRAME_SIZE), want);
    }
    for i in GROUP..2 * GROUP {
        assert!(shares(&w, &child, page, i), "part {i} of another group");
        assert_eq!(w.read(&child, LARGE + i * FRAME_SIZE), i + 1);
    }
    for i in 0..2 * GROUP {
        assert_eq!(w.read(&parent, LARGE + i * FRAME_SIZE), i + 1);
    }
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// In a group half private already, a part no one else holds any more is
/// made writable in place: no frame, no flush (design D5 of `cow-groups`).
fn a_part_no_longer_shared_is_made_writable_in_place<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parent = w.table();
    w.map(&parent, LARGE, PageSize::Large, RW);
    for i in 0..GROUP {
        w.write(&parent, LARGE + i * FRAME_SIZE, i + 1);
    }
    let page = w.page(&parent, LARGE);
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    // The template copies part 3: its frame is the child's alone.
    assert!(w.write(&parent, LARGE + 3 * FRAME_SIZE, 99));
    assert!(w.write(&child, LARGE + FRAME_SIZE, 50));
    let live = w.frames.live();
    let mut tlb = RecordingTlb::default();
    write_part(&mut w, &child, 2, 60, &mut tlb);
    assert_eq!(w.frames.live(), live + 6, "part 2 and parts 0, 4 to 7");
    tlb.flushed.sort_unstable();
    let parts: Vec<u64> = [0, 2, 4, 5, 6, 7].map(|i| LARGE + i * FRAME_SIZE).into();
    assert_eq!(tlb.flushed, parts, "part 3 not flushed");
    let t = child.translate(&w.mem, LARGE + 3 * FRAME_SIZE).unwrap();
    assert_eq!(t.phys & !0xfff, page + 3 * FRAME_SIZE, "in place");
    assert!(t.flags.is_writable() && !t.flags.contains(PageFlags::COPY_ON_WRITE));
    assert_eq!(w.read(&child, LARGE + 3 * FRAME_SIZE), 4);
    assert_eq!(w.read(&parent, LARGE + 3 * FRAME_SIZE), 99);
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// A group leaves read-only, invalid, write-or-execute and clean parts as
/// they are, word for word (design D5 of `cow-groups`).
fn a_group_leaves_other_parts_as_they_are<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let (parent, child, page) = forked_split(&mut w, GROUP);
    let slot = |w: &World<F>, i: u64| w.slot(&child, LARGE + i * FRAME_SIZE);
    let entry = |w: &World<F>, i: u64| w.mem.read_u64(slot(w, i));
    let e = entry(&w, 3);
    let read_only = F::with_cow(F::with_leaf_writable(e, false), false);
    let e5 = entry(&w, 5);
    let wx = F::leaf(
        F::address(e5),
        PageSize::Small,
        F::flags(e5).union(PageFlags::WRITE_OR_EXEC),
    );
    let clean = F::with_clean(entry(&w, 6), true);
    for (i, e) in [(3, read_only), (4, 0), (5, wx), (6, clean)] {
        let at = slot(&w, i);
        w.mem.write_u64(at, e);
    }
    w.frames.free(page + 4 * FRAME_SIZE, PageSize::Small); // unmapped
    let before = [3, 4, 5, 6].map(|i| entry(&w, i));
    let live = w.frames.live();
    write_part(&mut w, &child, 2, 60, &mut RecordingTlb::default());
    assert_eq!([3, 4, 5, 6].map(|i| entry(&w, i)), before, "word for word");
    assert_eq!(w.frames.live(), live + 3, "parts 2, 0 and 7");
    for i in [0, 7] {
        assert!(!shares(&w, &child, page, i));
        assert_eq!(w.read(&child, LARGE + i * FRAME_SIZE), i + 1);
    }
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

/// Frames that refuse after `k` copies: the write resolves, the first `k`
/// parts of the group are the copy's own, the rest still shared and
/// copied when written later (design D4 of `cow-groups`).
fn a_group_refused_after_k_copies<F: EntryFormat>() {
    let others = [0, 3, 4, 5, 6, 7];
    for k in 0..others.len() {
        let mut w = World::<F>::new();
        let (parent, child, page) = forked_split(&mut w, GROUP);
        w.frames.budget = Some(1 + k);
        write_part(&mut w, &child, 2, 60, &mut RecordingTlb::default());
        w.frames.budget = None;
        for (n, &i) in others.iter().enumerate() {
            assert_eq!(shares(&w, &child, page, i), n >= k, "k {k}, part {i}");
            assert_eq!(w.read(&child, LARGE + i * FRAME_SIZE), i + 1);
        }
        for &i in &others[k..] {
            assert!(w.write(&child, LARGE + i * FRAME_SIZE, 70 + i));
            assert_eq!(w.read(&parent, LARGE + i * FRAME_SIZE), i + 1);
        }
        for pt in [parent, child] {
            pt.destroy_lower_half(&mut w.mem, &mut w.frames);
        }
        assert_eq!(w.frames.live(), 0, "k {k}: every frame returned once");
    }
}

/// A fork of a fork: groups copy copies, and each hierarchy reads its own
/// bytes (design D5 of `cow-groups`).
fn groups_in_a_fork_of_a_fork<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let parts = 2 * GROUP;
    let (parent, child, _) = forked_split(&mut w, parts);
    let mut want: [Vec<u64>; 3] = core::array::from_fn(|_| (1..=parts).collect());
    want[1][1] = 50;
    assert!(w.write(&child, LARGE + 2 * FRAME_SIZE, 52));
    want[1][2] = 52;
    let grand = child.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    want[2] = want[1].clone();
    for (side, i, value) in [(2, 3, 303), (2, 9, 309), (1, 10, 110), (1, 3, 103)] {
        let pt = [&parent, &child, &grand][side];
        assert!(w.write(pt, LARGE + i * FRAME_SIZE, value));
        want[side][i as usize] = value;
        for (pt, want) in [&parent, &child, &grand].into_iter().zip(&want) {
            for j in 0..parts {
                assert_eq!(w.read(pt, LARGE + j * FRAME_SIZE), want[j as usize]);
            }
        }
    }
    for pt in [parent, child, grand] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

#[test]
fn groups_aarch64() {
    a_second_write_copies_its_group::<Aarch64>();
    a_part_no_longer_shared_is_made_writable_in_place::<Aarch64>();
    a_group_leaves_other_parts_as_they_are::<Aarch64>();
    a_group_refused_after_k_copies::<Aarch64>();
    groups_in_a_fork_of_a_fork::<Aarch64>();
}

#[test]
fn groups_x86_64() {
    a_second_write_copies_its_group::<X86_64>();
    a_part_no_longer_shared_is_made_writable_in_place::<X86_64>();
    a_group_leaves_other_parts_as_they_are::<X86_64>();
    a_group_refused_after_k_copies::<X86_64>();
    groups_in_a_fork_of_a_fork::<X86_64>();
}

/// Task 1.3 of `cow-groups`: random writes of two hierarchies to two split
/// 2 MiB pages, some with frames for only part of a group: each address
/// reads what its own hierarchy last wrote, and every frame goes back.
fn groups_model<F: EntryFormat>(ops: &[(bool, u16, Option<u8>)]) {
    const PARTS: u64 = 1024;
    let mut w = World::<F>::new();
    let parent = w.table();
    for page in [LARGE, LARGE + (2 << 20)] {
        w.map(&parent, page, PageSize::Large, RW);
    }
    for i in 0..PARTS {
        w.write(&parent, LARGE + i * FRAME_SIZE, i + 1);
    }
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let mut want: [Vec<u64>; 2] = core::array::from_fn(|_| (1..=PARTS).collect());
    for (n, &(side, part, budget)) in ops.iter().enumerate() {
        let pt = [&parent, &child][usize::from(side)];
        let at = LARGE + u64::from(part) * FRAME_SIZE;
        w.frames.budget = budget.map(usize::from);
        let done = pt.resolve_write(&mut w.mem, &mut w.frames, &mut RecordingTlb::default(), at);
        w.frames.budget = None;
        if done == Ok(true) {
            let t = pt.translate(&w.mem, at).unwrap();
            w.mem.write_u64(t.phys & !7, 1000 + n as u64);
            want[usize::from(side)][usize::from(part)] = 1000 + n as u64;
        } else {
            assert_eq!(done, Err(MapError::OutOfFrames), "refused only for frames");
        }
        let page = u64::from(part) & !511;
        for (pt, want) in [&parent, &child].into_iter().zip(&want) {
            for j in page..page + 512 {
                assert_eq!(
                    w.read(pt, LARGE + j * FRAME_SIZE),
                    want[j as usize],
                    "part {j}"
                );
            }
        }
    }
    for (pt, want) in [&parent, &child].into_iter().zip(&want) {
        for j in 0..PARTS {
            assert_eq!(w.read(pt, LARGE + j * FRAME_SIZE), want[j as usize]);
        }
    }
    for pt in [parent, child] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0, "every frame returned once");
}

fn group_op() -> impl Strategy<Value = (bool, u16, Option<u8>)> {
    // Parts in a few groups of each page, so that groups meet and pages
    // reach promotion; now and then frames for only part of a write.
    let part = prop_oneof![0u16..48, 512u16..560, 0u16..1024];
    (any::<bool>(), part, prop::option::weighted(0.15, 0u8..12))
}

proptest! {
    #[test]
    fn groups_keep_each_hierarchy_s_bytes_aarch64(ops in proptest::collection::vec(group_op(), 1..60)) {
        groups_model::<Aarch64>(&ops);
    }

    #[test]
    fn groups_keep_each_hierarchy_s_bytes_x86_64(ops in proptest::collection::vec(group_op(), 1..60)) {
        groups_model::<X86_64>(&ops);
    }
}

/// Addresses spread over different tables at every level, then three in
/// the 2 MiB page at [`LARGE`] (the first, second and last of its 4 KiB
/// frames), mapped only by [`Op::MapLarge`].
const ADDRS: [u64; 9] = [
    0x1000,
    0x2000,
    0x20_0000,
    0x4000_0000,
    0x80_0000_0000,
    0x7f00_0000_0000,
    LARGE + 0x8,
    LARGE + 0x1000,
    LARGE + 0x1f_f008,
];
/// Whether the model maps `at` as a page of a file ([`EntryFormat::FILE`]):
/// the 2 MiB page and one 4 KiB page of each two, so that marked and
/// unmarked ones are neighbours.
fn of_file(at: u64) -> bool {
    ADDRS.iter().position(|&a| a == at).unwrap() % 2 == 1 || at >= LARGE
}
/// Where [`Op::MapLarge`] maps a 2 MiB page.
const LARGE: u64 = 0x4000_0000_0000;
/// The addresses of [`ADDRS`] that 4 KiB pages are mapped at.
const SMALL: usize = 6;

#[derive(Debug, Clone)]
enum Op {
    Map(usize, usize),
    /// Maps a write-or-execute page (change `node-jit`).
    MapWx(usize, usize),
    /// Fetches an instruction from a page.
    Fetch(usize, usize),
    Write(usize, usize, u64),
    /// Zeros a page ([`PageTable::zero_page`]), unless it is a file's.
    Zero(usize, usize),
    /// Marks a cell's zero pages, from its first or in the step after it
    /// ([`PageTable::mark_zeros`]).
    Mark(usize),
    Unmap(usize, usize),
    /// Maps a 2 MiB page at [`LARGE`] (design D1 of `cow-small-pages`).
    MapLarge(usize),
    /// Unmaps whatever is mapped of the 2 MiB at [`LARGE`].
    UnmapLarge(usize),
    /// Splits the 2 MiB page at [`LARGE`] without a write
    /// ([`PageTable::split_page`]).
    Split(usize),
    /// Sets the permissions of a page, told nothing of its mark.
    Protect(usize, usize),
    Fork(usize),
    Clone(usize),
    /// A full copy that shares no page (design D21 of
    /// `add-cell-hierarchy`).
    Copy(usize),
    /// A full copy told to keep every page: it shares what the source
    /// cannot write in place, copy-on-write.
    CopyKeeping(usize),
    Destroy(usize),
    /// Holds a reference to every page of a cell another one can reach,
    /// after `unshare_tables`, as a snapshot does.
    Hold(usize),
    /// Parks a cell (change `park-idle-cells`): it leaves the cells.
    Park(usize),
    /// Unparks a parked cell: it joins the cells again.
    Unpark(usize),
    /// Parks a cell and unparks it at once: everything as it was.
    RoundTrip(usize),
    /// Drops a parked cell's list (a parked cell that ends).
    Release(usize),
}

/// The operations, with 2 MiB pages if `large` (each of their copies is
/// 2 MiB of the fake memory's words: these runs take fewer cases).
fn op(large: bool) -> BoxedStrategy<Op> {
    let small = prop_oneof![
        (0..4usize, 0..SMALL).prop_map(|(c, a)| Op::Map(c, a)),
        (0..4usize, 0..SMALL).prop_map(|(c, a)| Op::MapWx(c, a)),
        (0..4usize, 0..ADDRS.len()).prop_map(|(c, a)| Op::Fetch(c, a)),
        (0..4usize, 0..ADDRS.len(), 1..1000u64).prop_map(|(c, a, v)| Op::Write(c, a, v)),
        (0..4usize, 0..ADDRS.len()).prop_map(|(c, a)| Op::Zero(c, a)),
        (0..4usize).prop_map(Op::Mark),
        (0..4usize, 0..SMALL).prop_map(|(c, a)| Op::Unmap(c, a)),
        (0..4usize, 0..ADDRS.len()).prop_map(|(c, a)| Op::Protect(c, a)),
        (0..4usize).prop_map(Op::Fork),
        (0..4usize).prop_map(Op::Clone),
        (0..4usize).prop_map(Op::Destroy),
        (0..4usize).prop_map(Op::Hold),
        (0..4usize).prop_map(Op::Copy),
        (0..4usize).prop_map(Op::CopyKeeping),
        (0..4usize).prop_map(Op::Park),
        (0..4usize).prop_map(Op::Unpark),
        (0..4usize).prop_map(Op::RoundTrip),
        (0..4usize).prop_map(Op::Release),
    ];
    match large {
        true => prop_oneof![
            8 => small,
            2 => (0..4usize).prop_map(Op::MapLarge),
            1 => (0..4usize).prop_map(Op::UnmapLarge),
            1 => (0..4usize).prop_map(Op::Split),
            2 => (0..4usize).prop_map(Op::Fork),
            4 => (0..4usize, SMALL..ADDRS.len(), 1..1000u64)
                .prop_map(|(c, a, v)| Op::Write(c, a, v)),
        ]
        .boxed(),
        false => small.boxed(),
    }
}

/// A page with more than one holder is writable in no entry, whatever the
/// tables above it say.
fn assert_shared_pages_marked<F: EntryFormat>(w: &World<F>, pt: &PageTable<F>, op: &Op) {
    for (virt, page, size, flags) in w.leaves(pt) {
        assert!(
            !flags.is_writable() || !w.frames.is_shared(page, size),
            "{virt:#x} is shared and writable after {op:?}"
        );
    }
}

/// Marks the zero pages of `pt`, in as many steps as it takes.
fn mark_all<F: EntryFormat>(w: &mut World<F>, pt: &PageTable<F>) {
    let mut at = Some(0);
    while let Some(from) = at {
        at = pt.mark_zeros(&mut w.mem, from);
    }
}

/// The addresses of the pages of `pt` that carry the zero mark.
fn marked<F: EntryFormat>(w: &World<F>, pt: &PageTable<F>) -> Vec<u64> {
    (w.leaves(pt).iter())
        .filter(|(virt, ..)| pt.leaf_slot(&w.mem, *virt).unwrap().1 & F::ZERO != 0)
        .map(|&(virt, ..)| virt)
        .collect()
}

/// A page with the zero mark reads zero, whole, takes no write as it is and
/// is no file's.
fn assert_marked_pages_zero<F: EntryFormat>(
    w: &World<F>,
    pt: &PageTable<F>,
    op: &impl std::fmt::Debug,
) {
    for virt in marked(w, pt) {
        let t = pt.translate(&w.mem, virt).unwrap();
        let zero = (0..t.size.bytes())
            .step_by(0x1000)
            .all(|at| w.mem.is_zero_frame(t.phys + at));
        assert!(zero, "{virt:#x} is marked, not zero, after {op:?}");
        let file = pt.is_file(&w.mem, virt);
        assert!(!t.flags.is_writable() && !file, "{virt:#x} after {op:?}");
    }
}

/// Random sequences on up to four cells against a model of each cell's
/// memory: every read matches the model, a page held never changes, a page
/// with two holders is writable in no entry, no
/// page is ever writable and executable, a write-or-execute page always
/// runs and an ordinary one never does, a page is told to be of a file
/// exactly where it was mapped as one (spec `virtual-memory`), and all
/// frames return at the end.
fn model_check<F: EntryFormat>(ops: &[Op]) {
    let mut w = World::<F>::new();
    let mut held: Vec<(u64, PageSize, u64)> = Vec::new();
    let kernel = w.table();
    let mut parked: Vec<(Parked, BTreeMap<u64, u64>)> = Vec::new();
    let first = w.table();
    let mut cells: Vec<(PageTable<F>, BTreeMap<u64, u64>)> = vec![(first, BTreeMap::new())];
    // Write-or-execute addresses, the same in every cell (forks keep them).
    let mut wx = std::collections::BTreeSet::new();
    for op in ops {
        let n = cells.len();
        let used = |a: usize| cells.iter().any(|cell| cell.1.contains_key(&ADDRS[a]));
        match *op {
            Op::Map(c, a) if c < n && !cells[c].1.contains_key(&ADDRS[a]) && !wx.contains(&a) => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                w.map_of(of_file(ADDRS[a]), &pt, ADDRS[a], PageSize::Small, RW);
                cells[c].1.insert(ADDRS[a], 0);
            }
            Op::MapWx(c, a) if c < n && !used(a) => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                w.map_of(of_file(ADDRS[a]), &pt, ADDRS[a], PageSize::Small, WX);
                cells[c].1.insert(ADDRS[a], 0);
                wx.insert(a);
            }
            Op::Fetch(c, a) if c < n && cells[c].1.contains_key(&ADDRS[a]) => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                assert_eq!(w.fetch(&pt, ADDRS[a]), wx.contains(&a), "{op:?}");
            }
            Op::Write(c, a, v) if c < n && cells[c].1.contains_key(&ADDRS[a]) => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                assert!(w.write(&pt, ADDRS[a], v));
                cells[c].1.insert(ADDRS[a], v);
            }
            Op::Zero(c, a) if c < n => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                let there = cells[c].1.contains_key(&ADDRS[a]) && !of_file(ADDRS[a]);
                assert_eq!(w.zero(&pt, ADDRS[a]), Ok(there), "{op:?}");
                if there {
                    cells[c].1.insert(ADDRS[a], 0);
                }
            }
            Op::Mark(c) if c < n => mark_all(&mut w, &cells[c].0),
            Op::Unmap(c, a) if c < n && cells[c].1.contains_key(&ADDRS[a]) => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                w.unmap(&pt, ADDRS[a]);
                cells[c].1.remove(&ADDRS[a]);
            }
            Op::MapLarge(c) if c < n && !cells[c].1.contains_key(&ADDRS[SMALL]) => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                w.map_file(&pt, LARGE, PageSize::Large, RW);
                for &a in &ADDRS[SMALL..] {
                    cells[c].1.insert(a, 0);
                }
            }
            Op::UnmapLarge(c) if c < n && cells[c].1.contains_key(&ADDRS[SMALL]) => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                let mut at = LARGE;
                while at < LARGE + (2 << 20) {
                    let size = pt.translate(&w.mem, at).unwrap().size;
                    w.unmap(&pt, at);
                    at += size.bytes();
                }
                // The emptied last-level table of a split page goes too, as
                // the kernel's unmapping frees it.
                let frames = &mut w.frames;
                let (range, tlb) = (LARGE..LARGE + (2 << 20), &mut RecordingTlb::default());
                pt.free_empty_tables(&mut w.mem, tlb, range, &mut |t| {
                    frames.free(t, PageSize::Small)
                });
                for a in &ADDRS[SMALL..] {
                    cells[c].1.remove(a);
                }
            }
            Op::Split(c) if c < n && cells[c].1.contains_key(&ADDRS[SMALL]) => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                let tlb = &mut RecordingTlb::default();
                pt.split_page(&mut w.mem, &mut w.frames, tlb, LARGE)
                    .unwrap();
            }
            Op::Protect(c, a)
                if c < n && cells[c].1.contains_key(&ADDRS[a]) && !wx.contains(&a) =>
            {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                let tlb = &mut RecordingTlb::default();
                pt.unshare_path(&mut w.mem, &mut w.frames, tlb, ADDRS[a])
                    .unwrap();
                pt.protect(&mut w.mem, tlb, ADDRS[a], RW).unwrap();
            }
            Op::Fork(c) if c < n && n < 4 => {
                let child = cells[c]
                    .0
                    .fork_lower_half(&mut w.mem, &mut w.frames)
                    .unwrap();
                let model = cells[c].1.clone();
                cells.push((child, model));
            }
            Op::Clone(c) if c < n && n < 4 => {
                let copy = cells[c]
                    .0
                    .clone_lower_half(&mut w.mem, &mut w.frames, 0..LOWER_HALF_END)
                    .unwrap();
                let model = cells[c].1.clone();
                cells.push((copy, model));
            }
            Op::Copy(c) if c < n && n < 4 => {
                let copy = cells[c]
                    .0
                    .copy_lower_half(&mut w.mem, &mut w.frames, &mut |_| false)
                    .unwrap();
                assert!(!copy.shares(&w.mem, &w.frames, &mut |_| false), "{op:?}");
                let model = cells[c].1.clone();
                cells.push((copy, model));
            }
            Op::CopyKeeping(c) if c < n && n < 4 => {
                let copy = cells[c]
                    .0
                    .copy_lower_half(&mut w.mem, &mut w.frames, &mut |_| true)
                    .unwrap();
                let model = cells[c].1.clone();
                cells.push((copy, model));
            }
            Op::Destroy(c) if c < n && n > 1 => {
                let (pt, _) = cells.remove(c);
                pt.destroy_lower_half(&mut w.mem, &mut w.frames);
            }
            Op::Park(c) if c < n && n > 1 => {
                let (pt, model) = cells.remove(c);
                let list = pt.park(&mut w.mem, &mut w.frames).ok().expect("parked");
                parked.push((list, model));
            }
            Op::Unpark(p) if p < parked.len() && n < 4 => {
                let (list, model) = parked.remove(p);
                let pt = list.unpark(&mut w.mem, &mut w.frames, &kernel).unwrap();
                cells.push((pt, model));
            }
            Op::Release(p) if p < parked.len() => {
                parked.remove(p).0.release::<F>(&mut w.mem, &mut w.frames);
            }
            Op::RoundTrip(c) if c < n => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                cells[c].0 = round_trip(&mut w, pt, &kernel);
            }
            Op::Hold(c) if c < n => {
                let pt = PageTable::<F>::from_root(cells[c].0.root());
                pt.unshare_tables(&mut w.mem, &mut w.frames).unwrap();
                for (_, page, size, _) in w.leaves(&pt) {
                    if w.frames.is_shared(page, size) {
                        w.frames.share(page, size);
                        held.push((page, size, w.mem.read_u64(page)));
                    }
                }
            }
            _ => {}
        }
        for &(page, _, v) in &held {
            assert_eq!(w.mem.read_u64(page), v, "held {page:#x} after {op:?}");
        }
        for (pt, model) in &cells {
            assert_never_wx(&w, pt);
            assert_shared_pages_marked(&w, pt, op);
            assert_marked_pages_zero(&w, pt, op);
            for &a in &ADDRS {
                match model.get(&a) {
                    Some(&v) => {
                        assert_eq!(w.read(pt, a), v, "{a:#x} after {op:?}");
                        assert_eq!(pt.is_file(&w.mem, a), of_file(a), "{a:#x} after {op:?}");
                    }
                    None => assert!(pt.translate(&w.mem, a).is_none(), "{a:#x} after {op:?}"),
                }
            }
        }
    }
    for (list, model) in parked {
        let pt = list.unpark(&mut w.mem, &mut w.frames, &kernel).unwrap();
        for (&a, &v) in &model {
            assert_eq!(w.read(&pt, a), v, "{a:#x} after its unpark");
            assert_eq!(pt.is_file(&w.mem, a), of_file(a), "{a:#x}");
        }
        cells.push((pt, model));
    }
    for (pt, _) in cells {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    kernel.destroy_lower_half(&mut w.mem, &mut w.frames);
    for (page, size, _) in held {
        w.frames.free(page, size);
    }
    assert_eq!(w.frames.live(), 0, "leaked frames");
}

proptest! {
    #[test]
    fn model_aarch64(ops in proptest::collection::vec(op(false), 1..80)) {
        model_check::<Aarch64>(&ops);
    }

    #[test]
    fn model_x86_64(ops in proptest::collection::vec(op(false), 1..80)) {
        model_check::<X86_64>(&ops);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// The model with 2 MiB pages, split by their first copy-on-write
    /// (design D1 of `cow-small-pages`).
    #[test]
    fn model_large_aarch64(ops in proptest::collection::vec(op(true), 1..80)) {
        model_check::<Aarch64>(&ops);
    }

    #[test]
    fn model_large_x86_64(ops in proptest::collection::vec(op(true), 1..80)) {
        model_check::<X86_64>(&ops);
    }
}

/// A fork's root holds the kernel half as the parent's does (x86_64), and
/// shares the user tables of every root entry, wherever it lies among its
/// neighbours: the first and last of the user half, and alone or next to
/// another in a group of four.
#[test]
fn fork_root_keeps_the_kernel_half_and_every_user_table() {
    let mut w = World::<X86_64>::new();
    let kernel = w.table();
    let kernel_rw = PageFlags::WRITABLE.union(PageFlags::NO_EXECUTE);
    w.map(&kernel, 0xffff_8000_0000_0000, PageSize::Small, kernel_rw);
    w.map(&kernel, 0xffff_ffff_8000_0000, PageSize::Small, kernel_rw);
    let parent = w.table();
    parent.share_upper_half(&mut w.mem, &kernel);
    // Root entries 0, 1, 6 and 255.
    let user = [0x1000, 0x80_0000_0000, 0x300_0000_0000, 0x7f80_0000_0000];
    for virt in user {
        w.map(&parent, virt, PageSize::Small, RW);
        w.write(&parent, virt, virt);
    }
    let child = parent.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    for i in 0..512 {
        let at = |pt: &PageTable<X86_64>| w.mem.read_u64(pt.root() + i * 8);
        assert_eq!(at(&child), at(&parent), "root entry {i}");
    }
    for virt in user {
        assert_eq!(w.read(&child, virt), virt);
        assert!(w.write(&child, virt, 1), "copied on write");
        assert_eq!(w.read(&parent, virt), virt, "the parent keeps its page");
    }
    for virt in [0xffff_8000_0000_0000, 0xffff_ffff_8000_0000] {
        assert_eq!(
            child.translate(&w.mem, virt),
            kernel.translate(&w.mem, virt)
        );
    }
}

/// A cell sharing the kernel half (x86_64): a write fault or a mapping change
/// at a kernel address is never "resolved", and no kernel table changes.
#[test]
fn kernel_half_is_never_made_writable_or_private() {
    let mut w = World::<X86_64>::new();
    let kernel = w.table();
    let kernel_rw = PageFlags::WRITABLE.union(PageFlags::NO_EXECUTE);
    let read_only = PageFlags::empty();
    w.map(&kernel, 0xffff_8000_0000_0000, PageSize::Small, kernel_rw);
    w.map(&kernel, 0xffff_ffff_8000_0000, PageSize::Small, read_only);
    let cell = w.table();
    cell.share_upper_half(&mut w.mem, &kernel);
    let before = w.mem.clone();
    for virt in [
        0xffff_8000_0000_0000,
        0xffff_ffff_8000_0000,
        0xffff_8000_0001_0000,
    ] {
        assert_eq!(
            cell.resolve_write(
                &mut w.mem,
                &mut w.frames,
                &mut RecordingTlb::default(),
                virt
            ),
            Ok(false)
        );
        cell.unshare_path(
            &mut w.mem,
            &mut w.frames,
            &mut RecordingTlb::default(),
            virt,
        )
        .unwrap();
    }
    assert!(w.mem == before, "no kernel entry changed");
}

// --- Parking (change `park-idle-cells`) ------------------------------------

/// The user half of `pt` as entries: `(virt, level, entry, own)`, where an
/// own table's entry has its address cleared (its frame is the
/// hierarchy's to choose) and is walked; every other entry is as written.
fn dump<F: EntryFormat>(mem: &FakePhysicalMemory, pt: &PageTable<F>) -> Vec<(u64, u32, u64, bool)> {
    fn walk<F: EntryFormat>(
        mem: &FakePhysicalMemory,
        table: u64,
        level: u32,
        base: u64,
        entries: u64,
        out: &mut Vec<(u64, u32, u64, bool)>,
    ) {
        for i in 0..entries {
            let e = mem.read_u64(table + i * 8);
            if !F::is_valid(e) {
                continue;
            }
            let virt = base + i * (FRAME_SIZE << (9 * level));
            if !F::is_leaf(e, level) && F::table_writable(e) {
                // An unparked table starts its count of copies again
                // (design D5 of `cow-small-pages`): an estimate, not kept.
                out.push((virt, level, F::with_address(e, 0) & !COPIES_MASK, true));
                walk::<F>(mem, F::address(e), level - 1, virt, ENTRIES, out);
            } else {
                out.push((virt, level, e, false));
            }
        }
    }
    let mut out = Vec::new();
    walk::<F>(mem, pt.root(), 3, 0, ENTRIES / 2, &mut out);
    out
}

/// `entries` (a [`dump`]) without the own tables that lead to no other
/// entry: an unpark builds only the paths its entries need.
fn needed(entries: &[(u64, u32, u64, bool)]) -> Vec<(u64, u32, u64, bool)> {
    let span = |v: u64, l: u32| v..v + (FRAME_SIZE << (9 * l));
    entries
        .iter()
        .filter(|&&(v, l, _, own)| {
            !own || entries
                .iter()
                .any(|&(w, m, _, o)| !o && m < l && span(v, l).contains(&w))
        })
        .copied()
        .collect()
}

/// The frames of `pt`'s own tables, its root included.
fn own_tables<F: EntryFormat>(mem: &FakePhysicalMemory, pt: &PageTable<F>) -> Vec<u64> {
    let mut out = vec![pt.root()];
    let mut stack = vec![(pt.root(), 3u32, ENTRIES / 2)];
    while let Some((table, level, entries)) = stack.pop() {
        for i in 0..entries {
            let e = mem.read_u64(table + i * 8);
            if F::is_valid(e) && !F::is_leaf(e, level) && F::table_writable(e) {
                out.push(F::address(e));
                stack.push((F::address(e), level - 1, ENTRIES));
            }
        }
    }
    out
}

/// Every reference count but those of `pt`'s own tables.
fn others<F: EntryFormat>(w: &World<F>, pt: &PageTable<F>) -> BTreeMap<u64, (u32, PageSize)> {
    let mut refs = w.frames.refs.clone();
    for t in own_tables(&w.mem, pt) {
        assert_eq!(refs.remove(&t).map(|r| r.0), Some(1), "own table {t:#x}");
    }
    refs
}

/// Parks `pt` and unparks it, checking that its entries, the kernel half,
/// every frame's references and the number of frames held are as before,
/// but for own tables that led to nothing, which are not built again.
fn round_trip<F: EntryFormat>(
    w: &mut World<F>,
    pt: PageTable<F>,
    kernel: &PageTable<F>,
) -> PageTable<F> {
    let entries = dump(&w.mem, &pt);
    let refs = others(w, &pt);
    let live = w.frames.live();
    let own = own_tables(&w.mem, &pt).len();
    let list = pt.park(&mut w.mem, &mut w.frames).ok().expect("parked");
    assert_eq!(list.len(), entries.iter().filter(|e| !e.3).count());
    assert_eq!(w.frames.live(), live - own, "only the own tables freed");
    let mut held = Vec::new();
    list.for_each_held::<F, _>(&w.mem, &mut w.frames, &mut |_, p, s, sh| {
        held.push((p, s, sh))
    });
    let tables = list.tables();
    let pt = list.unpark(&mut w.mem, &mut w.frames, kernel).unwrap();
    let kept = needed(&entries);
    assert_eq!(dump(&w.mem, &pt), kept);
    let own = own_tables(&w.mem, &pt);
    assert_eq!(tables, own.len() as u64, "the tables it builds");
    let mut again = Vec::new();
    pt.for_each_held(&w.mem, &mut w.frames, &mut |_, p, s, sh| {
        again.push((p, s, sh))
    });
    again.retain(|(p, ..)| !own.contains(p));
    assert_eq!(held, again, "the list holds what the tables lead to");
    assert_eq!(others(w, &pt), refs);
    let dropped = entries.len() - kept.len();
    assert_eq!(w.frames.live(), live - dropped, "empty own tables dropped");
    for i in ENTRIES / 2..ENTRIES {
        assert_eq!(
            w.mem.read_u64(pt.root() + i * 8),
            w.mem.read_u64(kernel.root() + i * 8),
            "kernel entry {i}"
        );
    }
    pt
}

/// An idle fork of a template: after its first write it owns the root
/// and the three tables on the path; parked, it keeps that page and the
/// tables it shares, 16 bytes each, and frees its 4 tables.
fn idle_fork_parks_to_a_few_entries<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let kernel = w.table();
    let template = w.table();
    for virt in [0x40_0000, 0x40_1000, 0x7fff_ffff_e000, 0x7fff_ffff_f000] {
        w.map(&template, virt, PageSize::Small, RW);
        w.write(&template, virt, virt);
    }
    let fork = template.fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    assert!(w.write(&fork, 0x7fff_ffff_f000, 7));
    let page = w.page(&fork, 0x7fff_ffff_f000);
    let live = w.frames.live();
    assert_eq!(own_tables(&w.mem, &fork).len(), 4);
    let list = fork.park(&mut w.mem, &mut w.frames).ok().expect("parked");
    assert_eq!(w.frames.live(), live - 4, "its 4 own tables freed");
    // The written page and its neighbour (shared), and the root's shared
    // entry towards the image.
    let kept: Vec<(u64, u32)> = list.entries().map(|(v, l, _)| (v, l)).collect();
    assert_eq!(kept, [(0, 3), (0x7fff_ffff_e000, 0), (0x7fff_ffff_f000, 0)]);
    assert_eq!(list.bytes(), 3 * 16);
    let fork = list.unpark(&mut w.mem, &mut w.frames, &kernel).unwrap();
    assert_eq!(w.page(&fork, 0x7fff_ffff_f000), page, "no page copied");
    assert_eq!(w.read(&fork, 0x7fff_ffff_f000), 7);
    assert_eq!(w.read(&fork, 0x40_1000), 0x40_1000);
    assert!(
        w.write(&fork, 0x7fff_ffff_f000, 8),
        "its own page stays writable"
    );
    assert_eq!(w.page(&fork, 0x7fff_ffff_f000), page);
    assert!(
        w.write(&fork, 0x40_0000, 1),
        "a shared page is still copied"
    );
    assert_eq!(w.read(&template, 0x40_0000), 0x40_0000);
    for pt in [fork, template, kernel] {
        pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    }
    assert_eq!(w.frames.live(), 0, "leaked frames");
}

#[test]
fn idle_fork_parks_aarch64() {
    idle_fork_parks_to_a_few_entries::<Aarch64>();
}

#[test]
fn idle_fork_parks_x86_64() {
    idle_fork_parks_to_a_few_entries::<X86_64>();
}

/// Out of frames, an unpark gives every frame back and the list unchanged,
/// and succeeds once frames are there; large pages and an empty half too.
fn unpark_out_of_frames<F: EntryFormat>() {
    let mut w = World::<F>::new();
    let kernel = w.table();
    let empty = w
        .table()
        .park(&mut w.mem, &mut w.frames)
        .ok()
        .expect("parked");
    assert!(empty.is_empty());
    let pt = empty.unpark(&mut w.mem, &mut w.frames, &kernel).unwrap();
    pt.destroy_lower_half(&mut w.mem, &mut w.frames);
    let pt = w.table();
    w.map(&pt, 0x40_0000, PageSize::Large, RW);
    for virt in &ADDRS[..SMALL] {
        w.map(&pt, *virt, PageSize::Small, RO);
    }
    let mut list = pt.park(&mut w.mem, &mut w.frames).ok().expect("parked");
    let live = w.frames.live();
    let entries: Vec<_> = list.entries().collect();
    for budget in 0.. {
        w.frames.budget = Some(budget);
        match list.unpark(&mut w.mem, &mut w.frames, &kernel) {
            Ok(pt) => {
                w.frames.budget = None;
                assert!(budget > 1);
                let again = round_trip(&mut w, pt, &kernel);
                again.destroy_lower_half(&mut w.mem, &mut w.frames);
                break;
            }
            Err((back, e)) => {
                assert_eq!(e, MapError::OutOfFrames);
                assert_eq!(w.frames.live(), live, "budget {budget}: frames given back");
                assert_eq!(back.entries().collect::<Vec<_>>(), entries);
                list = back;
            }
        }
    }
    kernel.destroy_lower_half(&mut w.mem, &mut w.frames);
    assert_eq!(w.frames.live(), 0, "leaked frames");
}

#[test]
fn unpark_out_of_frames_aarch64() {
    unpark_out_of_frames::<Aarch64>();
}

#[test]
fn unpark_out_of_frames_x86_64() {
    unpark_out_of_frames::<X86_64>();
}
