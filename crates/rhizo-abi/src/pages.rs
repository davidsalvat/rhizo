//! Pages of files mapped into cells (design D1 of `add-dynamic-linking`): a
//! page the host published is one read-only frame for every mapping of the
//! same bytes in any cell (design D21 of `add-cell-hierarchy`); any other is
//! a copy of the mapping cell's own (design D1 of `count-kept-file-pages`).

use alloc::collections::{BTreeMap, BTreeSet};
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

/// A page kept: its name, held so that its key stays its own (the file's
/// block is not held), its frame, with one reference of the cache's, and how many
/// publications pin it.
#[derive(Debug)]
struct Kept {
    _name: PageName,
    phys: u64,
    pins: u32,
}

/// Published file pages kept in frames, by the identity of their contents
/// ([`Page::key`]; design D21 of `add-cell-hierarchy`). They are filled when
/// the host publishes them, never by a cell's mapping, so a hit or a miss
/// tells a cell nothing about another, and [`trim`](Self::trim) drops only
/// pages no cell maps.
#[derive(Debug, Default)]
pub struct PageCache {
    pages: BTreeMap<(usize, usize), Kept>,
    frames: BTreeSet<u64>,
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
            frames: BTreeSet::new(),
        }
    }

    /// Pages kept.
    pub fn len(&self) -> usize {
        self.pages.len()
    }

    /// Whether no page is kept.
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Whether `phys` is the frame of a page kept: one every domain may
    /// share.
    pub fn holds(&self, phys: u64) -> bool {
        self.frames.contains(&phys)
    }

    /// Drops every page no mapping uses, published or not, which frees its
    /// frame (design D21 of `add-cell-hierarchy`): a cell that maps one
    /// later copies it. A page a cell maps stays, so memory pressure from
    /// one cell never drops the pages another uses. Returns whether one was
    /// dropped.
    pub fn trim(&mut self, frames: &mut impl Frames) -> bool {
        let before = self.len();
        let owners = &mut self.frames;
        self.pages.retain(|_, kept| {
            let mapped = frames.is_shared(kept.phys, PageSize::Small);
            if !mapped {
                frames.free(kept.phys, PageSize::Small);
                owners.remove(&kept.phys);
            }
            mapped
        });
        if self.pages.is_empty() {
            *self = Self::new(); // gives back their last nodes
        }
        self.len() < before
    }

    /// The kept frame of `page`, with one reference for the caller; `None`
    /// if it is not kept or its frame counts no more references (a cell can
    /// map one page without end, finding S14): the caller takes a copy of
    /// its own ([`own_copy`]).
    pub fn share(&self, page: &Page, frames: &mut impl Frames) -> Option<u64> {
        let key = page.key().filter(|_| page.is_public())?;
        let phys = self.pages.get(&key)?.phys;
        frames.try_share(phys, PageSize::Small).then_some(phys)
    }

    /// Publishes `page` (design D21 of `add-cell-hierarchy`): fills its
    /// frame if it has none yet, and pins it until as many
    /// [`withdraw`](Self::withdraw) calls. Returns the frame and whether it
    /// was written now; `None` for a page that is not public or has no
    /// file data, or when memory runs out.
    pub fn publish(
        &mut self,
        page: &Page,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Option<(u64, bool)> {
        let key = page.key().filter(|_| page.is_public())?;
        let _name = page.name()?;
        if let Some(kept) = self.pages.get_mut(&key) {
            kept.pins = kept.pins.checked_add(1)?;
            return Some((kept.phys, false));
        }
        let phys = own_copy(page, mem, frames)?; // the cache's reference only
        self.frames.insert(phys);
        self.pages.insert(
            key,
            Kept {
                _name,
                phys,
                pins: 1,
            },
        );
        Some((phys, true))
    }

    /// Ends one publication of `page`: once no publication pins it, its
    /// public frame goes like any page kept, when nothing maps it.
    pub fn withdraw(&mut self, page: &Page) {
        let kept = page.key().and_then(|key| self.pages.get_mut(&key));
        if let Some(kept) = kept {
            kept.pins = kept.pins.saturating_sub(1);
        }
    }
}

impl<M: PhysicalMemory, A: Frames> FilePages<M, A> for PageCache {
    fn frame(&mut self, page: &Page, mem: &mut M, frames: &mut A) -> Option<u64> {
        self.share(page, frames)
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
        let (kept, _) = cache.publish(&page, &mut mem, &mut frames).unwrap();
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
    /// one frame for all, kept until, short of memory, no cell maps it; a
    /// page of a public file never published, and one that gave way, are
    /// the caller's own copies.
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

        let (lib, fresh) = cache.publish(&libc, &mut mem, &mut frames).unwrap();
        assert!(fresh && cache.holds(lib));
        assert_eq!(
            cache.publish(&libc, &mut mem, &mut frames),
            Some((lib, false)),
            "published again: the same frame"
        );
        let private = cache.publish(&data, &mut mem, &mut frames);
        assert_eq!(private, None, "a private file is not published");
        for _ in 0..2 {
            assert_eq!(cache.share(&libc, &mut frames), Some(lib));
        }
        for page in [&late, &data] {
            assert_eq!(cache.share(page, &mut frames), None);
        }

        // Trimmed (short of memory), the published page stays while a cell
        // maps it, and gives way once none does, pinned or not.
        frames.free(lib, PageSize::Small);
        assert!(!cache.trim(&mut frames) && cache.holds(lib));
        frames.free(lib, PageSize::Small);
        assert!(cache.trim(&mut frames) && cache.is_empty() && !cache.holds(lib));
        assert_eq!(cache.share(&libc, &mut frames), None, "copied from now on");
        cache.withdraw(&libc); // gone already: nothing to do
        assert_eq!(frames.outstanding(), 0);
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
        /// its page; a frame always holds its page's bytes, and every frame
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
            prop_assert!(cache.is_empty());
            prop_assert_eq!(frames.outstanding(), 0);
        }
    }
}
