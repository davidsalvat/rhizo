//! The heap blocks the maps of the page cache take and their entries, which
//! the kernel's tests count to see that nothing was lost.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use rhizo_abi::PageCache;
use rhizo_cell::testing::CountingFrames;
use rhizo_fs::{Fs, Page};
use rhizo_hal::testing::FakePhysicalMemory;

/// Counts the blocks this thread holds.
struct Counting;

thread_local! {
    static LIVE: Cell<i64> = const { Cell::new(0) };
}

fn count(blocks: i64) {
    _ = LIVE.try_with(|l| l.set(l.get() + blocks));
}

// SAFETY: every call goes to the system allocator unchanged; counting
// allocates nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(1);
        // SAFETY: the caller's contract is the system allocator's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count(-1);
        // SAFETY: `ptr` came from `alloc` above, with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static HEAP: Counting = Counting;

/// The first page of each of `n` published files.
fn pages(n: usize) -> Vec<Page> {
    let mut fs = Fs::new();
    for i in 0..n {
        let name = format!("/f{i}");
        fs.put_file(name.as_bytes(), &[i as u8; 16]).unwrap();
    }
    fs.publish();
    let first = |(ino, _)| fs.page(ino, 0).unwrap();
    fs.files().map(first).collect()
}

struct Kernel {
    cache: PageCache,
    mem: FakePhysicalMemory,
    frames: CountingFrames,
}

impl Kernel {
    fn new() -> Self {
        Self {
            cache: PageCache::new(),
            mem: FakePhysicalMemory::new(),
            frames: CountingFrames::new(4096),
        }
    }

    fn publish(&mut self, page: &Page) {
        let done = self.cache.publish(page, &mut self.mem, &mut self.frames);
        assert!(done.flatten().is_some());
    }

    /// Publishes `kept`, a cell mapping every other one, with `others`
    /// among them, which are then withdrawn.
    fn with(kept: &[Page], others: &[Page]) -> Self {
        let mut k = Self::new();
        for i in 0..kept.len().max(others.len()) {
            kept.get(i).into_iter().for_each(|p| k.publish(p));
            others.get(i).into_iter().for_each(|p| k.publish(p));
        }
        for page in kept.iter().step_by(2) {
            let mapped = k.cache.share(page, &mut k.mem, &mut k.frames);
            assert!(mapped.is_some());
        }
        others.iter().for_each(|p| k.cache.withdraw(p));
        k.cache.trim(&mut k.frames);
        k
    }

    /// The heap blocks the cache holds.
    fn blocks(self) -> i64 {
        let before = LIVE.get();
        drop(self.cache);
        before - LIVE.get()
    }

    /// Those once settled, and the entries, as the kernel's tests count them.
    fn counted(mut self) -> i64 {
        let entries = self.cache.settle();
        entries as i64 + self.blocks()
    }
}

/// Entries that stay take as many blocks whatever came and went beside them,
/// once [`PageCache::settle`] has run, which changes no entry.
#[test]
fn settled_maps_take_blocks_by_their_entries_alone() {
    let mut moved = 0;
    for n in 0..32 {
        let all = pages(4 * n);
        let kept: Vec<Page> = all.iter().step_by(4).cloned().collect();
        let others: Vec<Page> = (all.iter().enumerate())
            .filter(|(i, _)| i % 4 > 0)
            .map(|(_, p)| p.clone())
            .collect();
        let [alone, beside] = [&[][..], &others].map(|others| Kernel::with(&kept, others).blocks());
        moved += u32::from(alone != beside);

        let [alone, beside] = [&[][..], &others].map(|others| {
            let mut k = Kernel::with(&kept, others);
            let had = format!("{:?}", k.cache);
            let entries = k.cache.settle();
            assert_eq!(entries, kept.len() + k.cache.len());
            assert_eq!(format!("{:?}", k.cache), had, "the same entries");
            k.blocks()
        });
        assert_eq!(alone, beside, "{n} entries");
    }
    assert!(moved > 0, "without it they do not");
}

/// A page published and never withdrawn counts, whether its file is there or
/// gone, for any number of entries beside it.
#[test]
fn an_entry_left_behind_counts() {
    for n in 0..32 {
        let all = pages(n + 1);
        let clean = Kernel::with(&all[..n], &[]).counted();
        let there = Kernel::with(&all, &[]).counted();
        let mut k = Kernel::with(&all[..n], &[]);
        k.publish(&pages(1)[0]);
        k.cache.trim(&mut k.frames);
        let gone = k.counted();
        assert!(clean < there.min(gone), "{clean}, {there}, {gone}");
    }
}
