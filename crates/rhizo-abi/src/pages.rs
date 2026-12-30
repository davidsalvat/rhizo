//! Pages of files mapped into cells (design D1 of `add-dynamic-linking`): a
//! page the host published is one read-only frame for every mapping of the
//! same bytes in any cell (design D21 of `add-cell-hierarchy`); any other is
//! a copy of the mapping cell's own (design D1 of `count-kept-file-pages`).

use alloc::collections::BTreeMap;
use rhizo_cell::memory::write_bytes;
use rhizo_cell::space::Frames;
use rhizo_fs::{Page, PageName};
use rhizo_hal::PhysicalMemory;
use rhizo_mm::paging::PageSize;

/// Where the frames of mapped file pages come from.
pub trait FilePages<M, A> {
    /// A frame holding `page`'s bytes, the rest of it zero, with one
    /// reference for the caller; `None` when memory runs out.
    fn frame(&mut self, page: &Page, mem: &mut M, frames: &mut A) -> Option<u64>;

    /// `phys` was just written and will be executable (the kernel makes
    /// instruction fetch see it).
    fn code(&mut self, phys: u64) {
        let _ = phys;
    }
}

/// A page the host published: its name, held so that its key stays its own
/// (the file's block is not held), its frame, with one reference of the
/// cache's, unless it gave way, and how many publications pin it.
#[derive(Debug)]
struct Published {
    _name: PageName,
    phys: Option<u64>,
    pins: u32,
}

/// Published file pages kept in frames, by the identity of their contents
/// ([`Page::key`]; design D21 of `add-cell-hierarchy`). They are filled when
/// the host publishes them. Short of memory, [`trim`](Self::trim) drops the
/// frames no cell maps; that of a page still published is filled again by
/// the next mapping, for every cell (design D1 of `count-kept-file-pages`).
#[derive(Debug, Default)]
pub struct PageCache {
    pages: BTreeMap<(usize, usize), Published>,
    /// The page of each frame kept.
    frames: BTreeMap<u64, (usize, usize)>,
    /// The frame from which on [`give`](Self::give) looks: frames before it
    /// were looked at last.
    next: u64,
}

/// A frame of the caller's own holding `page`'s bytes, the rest zero.
pub fn own_copy(
    page: &Page,
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
) -> Option<u64> {
    let phys = frames.alloc()?;
    mem.zero_frame(phys);
    write_bytes(mem, phys, page.bytes());
    Some(phys)
}

impl PageCache {
    /// An empty cache.
    pub const fn new() -> Self {
        Self {
            pages: BTreeMap::new(),
            frames: BTreeMap::new(),
            next: 0,
        }
    }

    /// Frames kept.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Whether no frame is kept.
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Whether `phys` is a frame kept: one every domain may share.
    pub fn holds(&self, phys: u64) -> bool {
        self.frames.contains_key(&phys)
    }

    /// Frees every frame kept that no mapping uses, pinned or not (design
    /// D21 of `add-cell-hierarchy`). One a cell maps stays, so memory
    /// pressure from one cell never drops the pages another uses. Returns
    /// whether one was freed.
    pub fn trim(&mut self, frames: &mut impl Frames) -> bool {
        self.give(u64::MAX, frames) > 0
    }

    /// How many frames kept no mapping uses, counted up to `most`.
    pub fn unused(&self, most: u64, frames: &impl Frames) -> u64 {
        (self.in_turn().map(|(&phys, _)| phys))
            .filter(|&phys| !frames.is_shared(phys, PageSize::Small))
            .take(usize::try_from(most).unwrap_or(usize::MAX))
            .count() as u64
    }

    /// The frames kept, those looked at last at the end.
    fn in_turn(&self) -> impl Iterator<Item = (&u64, &(usize, usize))> {
        (self.frames.range(self.next..)).chain(self.frames.range(..self.next))
    }

    /// Frees up to `most` of the frames that [`trim`](Self::trim) would, and
    /// returns how many. The next call goes on after them, so that many
    /// small ones look at each frame once.
    pub fn give(&mut self, most: u64, frames: &mut impl Frames) -> u64 {
        let mut given = 0;
        while given < most {
            let unused = |&(&phys, _): &(&u64, _)| !frames.is_shared(phys, PageSize::Small);
            let Some((&phys, &key)) = self.in_turn().find(unused) else {
                break;
            };
            self.next = phys + 1;
            self.frames.remove(&phys);
            frames.free(phys, PageSize::Small);
            match self.pages.get_mut(&key) {
                Some(page) if page.pins > 0 => page.phys = None,
                _ => drop(self.pages.remove(&key)),
            }
            given += 1;
        }
        // Emptied maps give back their last nodes.
        if self.frames.is_empty() {
            self.frames = BTreeMap::new();
        }
        if self.pages.is_empty() {
            self.pages = BTreeMap::new();
        }
        given
    }

    /// Builds the maps anew from their entries, all of which stay, and
    /// returns how many there are: the heap blocks the maps take then depend
    /// only on that, not on what came and went beside them. For tests that
    /// count the kernel's.
    pub fn settle(&mut self) -> usize {
        self.pages = core::mem::take(&mut self.pages).into_iter().collect();
        self.frames = core::mem::take(&mut self.frames).into_iter().collect();
        self.pages.len() + self.frames.len()
    }

    /// The frame of published `page`, with one reference for the caller, and
    /// whether it was written now: it is again if it gave way and the page
    /// is still pinned. `None` for any other page, without memory in
    /// `frames`, or once the frame counts no more references (a cell can
    /// map one page without end, finding S14): the caller takes a copy of
    /// its own ([`own_copy`]).
    pub fn share(
        &mut self,
        page: &Page,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Option<(u64, bool)> {
        let key = page.key().filter(|_| page.is_public())?;
        let (phys, written) = self.filled(key, page, mem, frames)?;
        frames
            .try_share(phys, PageSize::Small)
            .then_some((phys, written))
    }

    /// The frame of the entry `key`, which is `page`'s, and whether it was
    /// written now; `None` without an entry or memory.
    fn filled(
        &mut self,
        key: (usize, usize),
        page: &Page,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Option<(u64, bool)> {
        let entry = self.pages.get_mut(&key)?;
        if let Some(phys) = entry.phys {
            return Some((phys, false));
        }
        let phys = own_copy(page, mem, frames)?; // the cache's reference only
        entry.phys = Some(phys);
        self.frames.insert(phys, key);
        Some((phys, true))
    }

    /// Publishes `page` (design D21 of `add-cell-hierarchy`): pins it until
    /// as many [`withdraw`](Self::withdraw) calls, and fills its frame if it
    /// has none. `None` for a page that is not public or has no file data;
    /// otherwise the frame and whether it was written now, or `None` within
    /// when memory runs out: a later mapping fills it.
    pub fn publish(
        &mut self,
        page: &Page,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Option<Option<(u64, bool)>> {
        let key = page.key().filter(|_| page.is_public())?;
        let _name = page.name()?;
        let entry = self.pages.entry(key).or_insert(Published {
            _name,
            phys: None,
            pins: 0,
        });
        entry.pins = entry.pins.checked_add(1)?;
        Some(self.filled(key, page, mem, frames))
    }

    /// Ends one publication of `page`: once no publication pins it, its
    /// frame goes for good when nothing maps it.
    pub fn withdraw(&mut self, page: &Page) {
        let Some(key) = page.key() else { return };
        if let Some(entry) = self.pages.get_mut(&key) {
            entry.pins = entry.pins.saturating_sub(1);
            if entry.pins == 0 && entry.phys.is_none() {
                self.pages.remove(&key);
            }
        }
    }
}

impl<M: PhysicalMemory, A: Frames> FilePages<M, A> for PageCache {
    fn frame(&mut self, page: &Page, mem: &mut M, frames: &mut A) -> Option<u64> {
        let shared = self.share(page, mem, frames);
        shared
            .map(|(phys, _)| phys)
            .or_else(|| own_copy(page, mem, frames))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rhizo_cell::testing::CountingFrames;
    use rhizo_hal::testing::FakePhysicalMemory;

    /// Issue #731: every mapping of a private page is a copy of the caller's
    /// own. However the file changes, a mapping after it gets the new bytes,
    /// and the one before keeps the old ones; a published page changed is
    /// private.
    #[test]
    fn a_private_page_is_the_callers_own_and_never_stale() {
        type Change = fn(&mut rhizo_fs::Fs, u32);
        let changes: [(&str, Change); 5] = [
            ("part of the page", |fs, fd| {
                fs.write(fd, b"!", Some(7)).unwrap();
            }),
            ("the whole page", |fs, fd| {
                fs.write(fd, &[8; 4096], Some(0)).unwrap();
            }),
            ("cut inside the page and grown again", |fs, fd| {
                fs.truncate(fd, 100).unwrap();
                fs.truncate(fd, 4096).unwrap();
            }),
            ("emptied and written", |fs, fd| {
                fs.truncate(fd, 0).unwrap();
                fs.write(fd, &[9; 4096], Some(0)).unwrap();
            }),
            (
                "by a copy of the files that is then the only one",
                |fs, fd| {
                    *fs = fs.clone();
                    fs.write(fd, b"?", Some(0)).unwrap();
                },
            ),
        ];
        let rw = rhizo_fs::OpenFlags {
            write: true,
            ..Default::default()
        };
        for ((how, change), public) in changes.into_iter().flat_map(|c| [(c, false), (c, true)]) {
            let mut mem = FakePhysicalMemory::new();
            let mut frames = CountingFrames::new(1024);
            let mut cache = PageCache::new();
            let mut fs = rhizo_fs::Fs::new();
            fs.put_file(b"/f", &[5u8; 4096]).unwrap();
            let (ino, _) = fs.file_at(b"/f").unwrap();
            if public {
                fs.publish();
                let page = fs.page(ino, 0).unwrap();
                cache.publish(&page, &mut mem, &mut frames).unwrap();
            }
            let fd = fs.open(None, b"/f", rw, 1).unwrap();
            let mut map = |fs: &rhizo_fs::Fs, i| {
                let page = fs.page(ino, i).unwrap();
                let phys = cache.frame(&page, &mut mem, &mut frames).unwrap();
                let mut bytes = [0u8; 4096];
                mem.read_bytes(phys, &mut bytes);
                assert!(bytes.starts_with(page.bytes()), "{how}");
                assert!(bytes[page.bytes().len()..].iter().all(|&b| b == 0));
                phys
            };
            let old = [map(&fs, 0), map(&fs.clone(), 0)];
            assert_eq!(old[0] == old[1], public, "{how}: only a published one");
            change(&mut fs, fd);
            let new = [map(&fs, 0), map(&fs, 0)];
            assert!(new[0] != new[1] && !old.contains(&new[0]), "{how}");
            let past = map(&fs, 5); // past the end: zeros
            let mut bytes = [0u8; 4096];
            mem.read_bytes(old[0], &mut bytes);
            assert_eq!(bytes, [5; 4096], "{how}: the old bytes stay mapped");
            for phys in old.into_iter().chain(new).chain([past]) {
                frames.free(phys, PageSize::Small);
            }
            assert_eq!(cache.trim(&mut frames), public, "nothing private is kept");
            assert_eq!(frames.outstanding(), 0);
        }
    }

    /// Finding S14: a page mapped more times than a frame counts gets
    /// copies of its own past the count; nothing panics or leaks.
    #[test]
    fn a_page_shared_without_end_gets_copies() {
        let mut fs = rhizo_fs::Fs::new();
        fs.put_file(b"/f", b"!").unwrap();
        fs.publish();
        let (ino, _) = fs.file_at(b"/f").unwrap();
        let mut mem = FakePhysicalMemory::new();
        let mut frames = CountingFrames::new(1024);
        frames.max_refs = 3;
        let mut cache = PageCache::new();
        let page = fs.page(ino, 0).unwrap();
        let published = cache.publish(&page, &mut mem, &mut frames).flatten();
        let (kept, _) = published.unwrap();
        let got: Vec<u64> = (0..4)
            .map(|_| cache.frame(&page, &mut mem, &mut frames).unwrap())
            .collect();
        assert_eq!(got[..2], [kept, kept], "shared while it counts");
        for &copy in &got[2..] {
            assert!(copy != kept && !frames.is_shared(copy, PageSize::Small));
            assert_eq!(mem.read_u64(copy), u64::from(b'!'), "the page's bytes");
        }
        for phys in got {
            frames.free(phys, PageSize::Small);
        }
        cache.trim(&mut frames);
        assert_eq!(frames.outstanding(), 0);
    }

    /// Design D21 of `add-cell-hierarchy`: a page that was published takes
    /// one frame for all, which gives way once, short of memory, no cell
    /// maps it, and comes back while the page is published; a page of a
    /// public file never published is the caller's own copy.
    #[test]
    fn only_published_pages_are_shared() {
        let mut set = rhizo_fs::Fs::new();
        set.put_file(b"/lib/libc.so", &[1u8; 4096]).unwrap();
        set.put_file(b"/lib/late.so", &[2u8; 4096]).unwrap();
        set.publish();
        set.put_file(b"/data", &[3u8; 4096]).unwrap(); // private
        let page = |path: &[u8]| set.page(set.file_at(path).unwrap().0, 0).unwrap();
        let (libc, late, data) = (page(b"/lib/libc.so"), page(b"/lib/late.so"), page(b"/data"));
        let mut mem = FakePhysicalMemory::new();
        let mut frames = CountingFrames::new(1024);
        let mut cache = PageCache::new();

        let published = cache.publish(&libc, &mut mem, &mut frames).flatten();
        let (lib, fresh) = published.unwrap();
        assert!(fresh && cache.holds(lib));
        assert_eq!(
            cache.publish(&libc, &mut mem, &mut frames),
            Some(Some((lib, false))),
            "published again: the same frame"
        );
        let private = cache.publish(&data, &mut mem, &mut frames);
        assert_eq!(private, None, "a private file is not published");
        for _ in 0..2 {
            let shared = cache.share(&libc, &mut mem, &mut frames);
            assert_eq!(shared, Some((lib, false)));
        }
        for page in [&late, &data] {
            assert_eq!(cache.share(page, &mut mem, &mut frames), None);
        }

        // Trimmed (short of memory), the published page's frame stays while
        // a cell maps it, and gives way once none does.
        frames.free(lib, PageSize::Small);
        assert!(!cache.trim(&mut frames) && cache.holds(lib));
        frames.free(lib, PageSize::Small);
        assert!(cache.trim(&mut frames) && cache.is_empty() && !cache.holds(lib));
        assert_eq!(frames.outstanding(), 0);

        // Still published, the next mapping fills it again for all, once
        // there is memory; withdrawn as often as published, none does.
        let mut none = CountingFrames::new(1024);
        none.limit = 0;
        assert_eq!(cache.share(&libc, &mut mem, &mut none), None);
        let (again, written) = cache.share(&libc, &mut mem, &mut frames).unwrap();
        assert!(written && cache.holds(again));
        assert_eq!(mem.read_u64(again), u64::from_le_bytes([1; 8]));
        let shared = cache.share(&libc, &mut mem, &mut frames);
        assert_eq!(shared, Some((again, false)), "one frame for all");
        for _ in 0..2 {
            cache.withdraw(&libc);
            frames.free(again, PageSize::Small);
        }
        assert!(cache.trim(&mut frames));
        assert_eq!(cache.share(&libc, &mut mem, &mut frames), None);
        assert!(cache.pages.is_empty(), "nothing left of it");
        assert_eq!(frames.outstanding(), 0);

        // Published without memory for it, a later mapping fills it.
        let published = cache.publish(&late, &mut mem, &mut none);
        assert_eq!(published, Some(None));
        let (phys, written) = cache.share(&late, &mut mem, &mut frames).unwrap();
        assert!(written && cache.holds(phys));

        // Withdrawn between the shortage and the next mapping: that copies.
        frames.free(phys, PageSize::Small);
        assert!(cache.trim(&mut frames));
        cache.withdraw(&late);
        assert!(cache.pages.is_empty(), "nothing left of it");
        assert_eq!(cache.share(&late, &mut mem, &mut frames), None);
        assert_eq!(frames.outstanding(), 0);
    }

    /// Design D2 of `drop-only-what-serves`: of the frames kept, as many go
    /// as are asked for, never one a cell maps, and one filled again can go
    /// again.
    #[test]
    fn as_many_pages_go_as_are_asked_for() {
        let mut set = rhizo_fs::Fs::new();
        for i in 0..8u8 {
            set.put_file(&[b'/', b'a' + i], &[i; 4096]).unwrap();
        }
        set.publish();
        let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
        let mut cache = PageCache::new();
        let pages: Vec<Page> = set
            .files()
            .map(|(ino, _)| set.page(ino, 0).unwrap())
            .collect();
        for page in &pages {
            cache.publish(page, &mut mem, &mut frames).unwrap();
        }
        let mapped = [1, 4].map(|i| cache.share(&pages[i], &mut mem, &mut frames).unwrap().0);

        assert_eq!([0, 5, 6, 9].map(|n| cache.unused(n, &frames)), [0, 5, 6, 6]);
        assert_eq!((cache.give(0, &mut frames), cache.len()), (0, 8));
        assert_eq!((cache.give(4, &mut frames), cache.len()), (4, 4));
        let gone = |cache: &PageCache| {
            pages
                .iter()
                .position(|p| cache.pages[&p.key().unwrap()].phys.is_none())
        };
        let again = gone(&cache).unwrap();
        let (phys, _) = cache.share(&pages[again], &mut mem, &mut frames).unwrap();
        frames.free(phys, PageSize::Small);
        assert_eq!(cache.unused(9, &frames), 3);
        assert_eq!(cache.give(9, &mut frames), 3, "no more than there are");
        assert_eq!(cache.len(), 2);
        assert!(mapped.iter().all(|&phys| cache.holds(phys)));
    }

    #[derive(Debug, Clone)]
    enum Op {
        /// Cell, file, page.
        Map(usize, usize, u64),
        Unmap(usize),
        /// A cell writes a byte of the file, or cuts it.
        Write(usize, usize, u8),
        Publish(usize),
        Withdraw(usize),
        Trim,
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            4 => (0..3usize, 0..3usize, 0..2u64).prop_map(|(c, f, p)| Op::Map(c, f, p)),
            2 => (0..16usize).prop_map(Op::Unmap),
            1 => (0..3usize, 0..3usize, any::<u8>()).prop_map(|(c, f, b)| Op::Write(c, f, b)),
            1 => (0..3usize).prop_map(Op::Publish),
            1 => (0..3usize).prop_map(Op::Withdraw),
            1 => Just(Op::Trim),
        ]
    }

    const FILES: [&[u8]; 3] = [b"/lib/a.so", b"/lib/b.so", b"/data"];

    proptest! {
        /// Whatever three cells map, write, and the host publishes, withdraws
        /// or trims, a mapping shares its frame only if the host published
        /// its page, and always while it does; a frame always holds its page's bytes, and every frame
        /// comes back.
        #[test]
        fn no_mapping_shares_a_private_page(ops in proptest::collection::vec(op(), 1..60)) {
            let mut base = rhizo_fs::Fs::new();
            for (i, path) in FILES.iter().enumerate() {
                base.put_file(path, &[i as u8 + 1; 2 * 4096]).unwrap();
                if i == 1 {
                    base.publish(); // two public files, then a private one
                }
            }
            let ino = |f: usize| base.file_at(FILES[f]).unwrap().0;
            let mut cells: Vec<rhizo_fs::Fs> = (0..3).map(|_| base.clone()).collect();
            let mut mem = FakePhysicalMemory::new();
            let mut frames = CountingFrames::new(4096);
            let mut cache = PageCache::new();
            let (mut mapped, mut pins) = (Vec::new(), Vec::new());
            for op in &ops {
                match *op {
                    Op::Map(c, f, i) => {
                        let page = cells[c].page(ino(f), i).unwrap();
                        let phys = cache.frame(&page, &mut mem, &mut frames).unwrap();
                        if frames.is_shared(phys, PageSize::Small) {
                            prop_assert!(cache.holds(phys) && page.is_public(), "{:?}", op);
                        }
                        let pinned = pins.iter().any(|p: &Page| p.key() == page.key());
                        if pinned && page.is_public() {
                            prop_assert!(cache.holds(phys), "trimmed or not: {:?}", op);
                        }
                        let mut bytes = [0u8; 4096];
                        mem.read_bytes(phys, &mut bytes);
                        let (data, rest) = bytes.split_at(page.bytes().len());
                        prop_assert!(data == page.bytes() && rest.iter().all(|&b| b == 0));
                        mapped.push(phys);
                    }
                    Op::Unmap(i) if i < mapped.len() => {
                        frames.free(mapped.swap_remove(i), PageSize::Small);
                    }
                    Op::Write(c, f, b) => {
                        let fs = &mut cells[c];
                        let flags = rhizo_fs::OpenFlags {
                            write: true,
                            ..Default::default()
                        };
                        let fd = fs.open(None, FILES[f], flags, 1).unwrap();
                        if b == 0 {
                            fs.truncate(fd, 1).unwrap();
                            fs.truncate(fd, 2 * 4096).unwrap();
                        } else {
                            fs.write(fd, &[b], Some(0)).unwrap();
                        }
                    }
                    Op::Publish(f) => {
                        for i in 0..2 {
                            let page = base.page(ino(f), i).unwrap();
                            if cache.publish(&page, &mut mem, &mut frames).is_some() {
                                pins.push(page);
                            }
                        }
                    }
                    Op::Withdraw(f) => {
                        let key = base.page(ino(f), 0).unwrap().key();
                        if let Some(at) = pins.iter().position(|p| p.key() == key) {
                            cache.withdraw(&pins.swap_remove(at));
                        }
                    }
                    Op::Trim => {
                        cache.trim(&mut frames);
                    }
                    _ => {}
                }
            }
            for phys in mapped {
                frames.free(phys, PageSize::Small);
            }
            for page in pins {
                cache.withdraw(&page);
            }
            drop(cells);
            cache.trim(&mut frames);
            prop_assert!(cache.is_empty() && cache.pages.is_empty());
            prop_assert_eq!(frames.outstanding(), 0);
        }
    }
}
