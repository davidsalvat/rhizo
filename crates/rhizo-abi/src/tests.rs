//! Host tests: each call runs against a real page-table hierarchy in fake
//! physical memory, through the same entry point the kernel uses.

use super::*;
use rhizo_cell::testing::CountingFrames;
use rhizo_cell::threads::Wait;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingConsole, RecordingTlb};
use rhizo_mm::paging::{Aarch64, PageSize};

#[derive(Default)]
pub(crate) struct FakeServices {
    pub(crate) console: RecordingConsole,
    log: String,
    pub(crate) clock: u64,
    /// Bytes the cell may still store (`None`: unlimited).
    pub(crate) room: Option<u64>,
    /// The most frames a cell without a memory limit may hold (`None`: any).
    pub(crate) most: Option<u64>,
    /// Word 0 of the FP/SIMD state "in the CPU" (`save_fp`), if any.
    cpu_fp: Option<u64>,
    /// The memory cells share (`memory`).
    memory: u64,
    /// The egress refusals reported (`egress_denied`).
    pub(crate) denied: Vec<(u32, rhizo_net::Proto, [u8; 4], u16)>,
    /// Messages and handles received from other cells (`received`).
    pub(crate) received: u32,
    /// The frame `return_page` gives (`None`: none).
    pub(crate) return_page: Option<u64>,
    /// Bytes `set_aside` and not released.
    pub(crate) aside: Option<u64>,
    /// The processes asked for (`None`: the cell may make none).
    pub(crate) forks: Option<Vec<(u32, Fork)>>,
    /// Whether `set_aside` refuses every copy, whatever room there is.
    pub(crate) no_copies: bool,
    /// Calls of `fp_replaced`.
    pub(crate) fp_replaced: u32,
    /// Random bytes given.
    pub(crate) random: u64,
    /// What the calls said they print, and whether one ended short of it.
    pub(crate) expected: Vec<u64>,
    pub(crate) less: u32,
    /// Whether every piece of a long call is told to give up the CPU.
    pub(crate) wanted: bool,
}

impl Console for FakeServices {
    fn write_bytes(&mut self, bytes: &[u8]) {
        self.console.write_bytes(bytes);
    }
}

impl Services for FakeServices {
    fn makes_processes(&mut self) -> bool {
        self.forks.is_some()
    }
    fn fork(&mut self, _: u32, tid: u32, fork: Fork) -> bool {
        self.forks.as_mut().expect("it may").push((tid, fork));
        true
    }
    fn log(&mut self, message: core::fmt::Arguments<'_>) {
        self.log.push_str(&format!("{message}\n"));
    }
    fn monotonic_ns(&mut self) -> u64 {
        self.clock
    }
    fn realtime_ns(&mut self) -> u64 {
        1_700_000_000_000_000_000 + self.clock
    }
    fn random(&mut self, out: &mut [u8]) {
        out.fill(0xa5);
        self.random += out.len() as u64;
    }
    fn wanted(&mut self, _cell: u32) -> bool {
        self.wanted
    }
    fn expect_output(&mut self, bytes: u64) {
        self.expected.push(bytes);
    }
    fn less_output(&mut self) {
        self.less += 1;
    }
    fn can_store(&mut self, bytes: u64, holds: u64) -> bool {
        if self.most.is_some_and(|most| holds > most) {
            return false;
        }
        match &mut self.room {
            None => true,
            Some(room) if *room >= bytes => {
                *room -= bytes;
                true
            }
            Some(_) => false,
        }
    }
    fn set_aside(&mut self, bytes: u64, _: u64, _: u64, holds: u64) -> bool {
        assert_eq!(self.aside, None, "released before");
        let ok = !(self.no_copies && bytes > 0) && self.can_store(bytes, holds);
        self.aside = ok.then_some(bytes);
        ok
    }
    fn release(&mut self) {
        let bytes = self.aside.take().unwrap_or(0);
        if let Some(room) = &mut self.room {
            *room += bytes;
        }
    }
    fn memory(&mut self) -> u64 {
        self.memory
    }
    fn save_fp(&mut self, fp: &mut rhizo_cell::FpState) {
        if let Some(word) = self.cpu_fp {
            fp.0[0] = word;
        }
    }
    fn egress_denied(&mut self, cell: u32, proto: rhizo_net::Proto, ip: [u8; 4], port: u16) {
        self.denied.push((cell, proto, ip, port));
    }
    fn received(&mut self) {
        self.received += 1;
    }
    fn fp_replaced(&mut self) {
        self.fp_replaced += 1;
    }
    fn return_page(&mut self) -> Option<u64> {
        self.return_page
    }
}

/// A cell with one writable page at `DATA`, a read-only page at `RO`, and
/// its heap starting at `HEAP`.
pub(crate) struct World {
    pub(crate) cell: Cell,
    pub(crate) abi: Abi,
    pub(crate) mem: FakePhysicalMemory,
    tlb: RecordingTlb,
    pub(crate) frames: CountingFrames,
    pub(crate) services: FakeServices,
    pub(crate) fs: rhizo_fs::Fs,
    pub(crate) net: rhizo_net::Net,
    /// The cell tree and grant table the kernel keeps beside the sockets.
    pub(crate) tree: rhizo_cap::Tree,
    pub(crate) grants: rhizo_cap::Grants,
    /// Signals for other cells the kernel would post.
    pub(crate) notices: rhizo_cell::signals::Notices,
    pub(crate) pages: PageCache,
    /// Keeps the cell's write-or-execute ranges, and backs their pages
    /// for system calls when told to, as the kernel's pager does.
    pub(crate) pager: Ranges,
    /// Deadline of the last blocked call (kept, as the kernel does).
    pub(crate) deadline: Option<u64>,
    /// The last call waits on descriptors: with this deadline.
    pub(crate) io: Option<Option<u64>>,
    /// Whether a call reached the sockets.
    pub(crate) used_net: bool,
}

/// The sockets, noting whether a call reached them, with the tree, the
/// grants and the notices.
struct Noting<'a>(
    &'a mut rhizo_net::Net,
    &'a mut bool,
    &'a rhizo_cap::Tree,
    &'a mut rhizo_cap::Grants,
    &'a mut rhizo_cell::signals::Notices,
);

impl Sockets for Noting<'_> {
    fn net(&mut self) -> &mut rhizo_net::Net {
        *self.1 = true;
        self.0
    }
    fn handles(&mut self) -> Option<Handles<'_>> {
        *self.1 = true;
        Some(Handles {
            tree: self.2,
            grants: self.3,
            net: self.0,
        })
    }
    /// As the kernel does, without its framing of each piece.
    fn output(&mut self, cell: u32, bytes: &[u8]) {
        self.0.tell(cell, bytes);
    }
    fn notify(&mut self, notice: rhizo_cell::signals::Notice, from: u32) -> bool {
        self.4.push(notice, from).is_ok()
    }
}

pub(crate) const DATA: u64 = 0x10_0000;
const RO: u64 = 0x11_0000;
const HEAP: u64 = 0x20_0000;

impl World {
    pub(crate) fn new(arch: Arch) -> Self {
        let mut mem = FakePhysicalMemory::new();
        let mut frames = CountingFrames::new(1024);
        let mut tlb = RecordingTlb::default();
        let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
        let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
        space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, DATA, FRAME_SIZE, rw).unwrap();
        let ro = PageFlags::USER | PageFlags::NO_EXECUTE;
        space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, RO, FRAME_SIZE, ro).unwrap();
        Self {
            cell: Cell {
                domain: 5, // a root's domain is its identifier
                ..Cell::new(5, pt.root(), 0x40_0000, STACK_TOP - 64, HEAP)
            },
            abi: Abi::new(arch),
            mem,
            tlb,
            frames,
            services: FakeServices::default(),
            fs: rhizo_fs::Fs::new(),
            net: rhizo_net::Net::new(),
            tree: rhizo_cap::Tree::new(),
            grants: rhizo_cap::Grants::new(),
            notices: rhizo_cell::signals::Notices::new(),
            pages: PageCache::new(),
            pager: Ranges::default(),
            deadline: None,
            io: None,
            used_net: false,
        }
    }

    pub(crate) fn pt(&self) -> PageTable<Aarch64> {
        PageTable::from_root(self.cell.root)
    }

    /// Calls `name` (AArch64 numbering unless the world is x86_64).
    pub(crate) fn call(&mut self, nr: u64, args: &[u64]) -> (i64, Outcome) {
        let regs = &mut self.cell.regs_mut().gpr;
        match self.abi.arch {
            Arch::Aarch64 => {
                regs[8] = nr;
                regs[..args.len()].copy_from_slice(args);
            }
            Arch::X86_64 => {
                regs[0] = nr;
                for (&slot, &v) in [5, 4, 3, 9, 7, 8].iter().zip(args) {
                    regs[slot] = v;
                }
            }
        }
        let mut cx: Context<_, _, _, _, (_, _, _, _, _)> = Context {
            pt: self.pt(),
            mem: &mut self.mem,
            tlb: &mut self.tlb,
            frames: &mut self.frames,
            services: &mut self.services,
            fs: &mut self.fs,
            net: &mut Noting(
                &mut self.net,
                &mut self.used_net,
                &self.tree,
                &mut self.grants,
                &mut self.notices,
            ),
            deadline: self.deadline.take(),
            pager: &mut self.pager,
            pages: &mut self.pages,
        };
        let out = self.abi.handle(&mut self.cell, &mut cx);
        // A thread waiting on descriptors keeps its deadline and makes its
        // call again when it runs, as the kernel does when it wakes it. The
        // kernel looks for such a wait only after `Block`.
        let thread = self.cell.threads.current_mut();
        self.io = match thread.wait {
            Wait::Io { until } => {
                assert_eq!(out, Outcome::Block);
                thread.wait = Wait::Again;
                self.deadline = until;
                Some(until)
            }
            _ => None,
        };
        (self.cell.regs().gpr[0] as i64, out)
    }

    /// The disk of the cell's volumes answered (see [`Abi::disk_answered`]).
    pub(crate) fn disk_answered(&mut self) -> bool {
        self.abi.disk_answered(&mut self.cell, &mut self.fs)
    }

    /// The deadline the current thread sleeps until, if it sleeps; it is
    /// then made runnable again, as the kernel does at that time.
    fn slept(&mut self) -> Option<u64> {
        let thread = self.cell.threads.current_mut();
        match core::mem::replace(&mut thread.wait, Wait::Ready) {
            Wait::Sleep(until) => Some(until),
            _ => None,
        }
    }

    /// Delivers what the current thread can take, as the kernel does
    /// before the cell's code runs again.
    pub(crate) fn deliver(&mut self) -> Delivered {
        let mut cx: Context<_, _, _, _, (_, _, _, _, _)> = Context {
            pt: self.pt(),
            mem: &mut self.mem,
            tlb: &mut self.tlb,
            frames: &mut self.frames,
            services: &mut self.services,
            fs: &mut self.fs,
            net: &mut Noting(
                &mut self.net,
                &mut self.used_net,
                &self.tree,
                &mut self.grants,
                &mut self.notices,
            ),
            deadline: None,
            pager: &mut self.pager,
            pages: &mut self.pages,
        };
        self.abi.deliver(&mut self.cell, &mut cx)
    }

    /// Posts a signal from another cell (see [`Abi::notice`]).
    pub(crate) fn notice(&mut self, notice: rhizo_cell::signals::Notice) -> bool {
        let mut cx: Context<_, _, _, _, (_, _, _, _, _)> = Context {
            pt: self.pt(),
            mem: &mut self.mem,
            tlb: &mut self.tlb,
            frames: &mut self.frames,
            services: &mut self.services,
            fs: &mut self.fs,
            net: &mut Noting(
                &mut self.net,
                &mut self.used_net,
                &self.tree,
                &mut self.grants,
                &mut self.notices,
            ),
            deadline: None,
            pager: &mut self.pager,
            pages: &mut self.pages,
        };
        self.abi.notice(&mut self.cell, &mut cx, notice)
    }

    /// A fault of the current thread raising `sig` (see [`Abi::fault`]).
    pub(crate) fn fault(
        &mut self,
        sig: u8,
        info: rhizo_cell::signals::Info,
        esr: Option<u64>,
    ) -> Delivered {
        let mut cx: Context<_, _, _, _, (_, _, _, _, _)> = Context {
            pt: self.pt(),
            mem: &mut self.mem,
            tlb: &mut self.tlb,
            frames: &mut self.frames,
            services: &mut self.services,
            fs: &mut self.fs,
            net: &mut Noting(
                &mut self.net,
                &mut self.used_net,
                &self.tree,
                &mut self.grants,
                &mut self.notices,
            ),
            deadline: None,
            pager: &mut self.pager,
            pages: &mut self.pages,
        };
        self.abi.fault(&mut self.cell, &mut cx, sig, info, esr)
    }

    /// Maps `len` bytes of fresh memory at `addr` with `flags`.
    pub(crate) fn map(&mut self, addr: u64, len: u64, flags: PageFlags) {
        let pt = self.pt();
        space::map_anonymous(
            &pt,
            &mut self.mem,
            &mut self.tlb,
            &mut self.frames,
            addr,
            len,
            flags,
        )
        .unwrap();
    }

    /// A frame of its own, as the kernel's return page is one.
    pub(crate) fn frame(&mut self) -> u64 {
        self.frames.alloc().unwrap()
    }

    /// Where `virt` is mapped, and with which flags.
    pub(crate) fn translate(&self, virt: u64) -> Option<rhizo_mm::paging::Translation> {
        self.pt().translate(&self.mem, virt)
    }

    pub(crate) fn poke(&mut self, addr: u64, data: &[u8]) {
        memory::copy_to(&self.pt(), &mut self.mem, addr, data).unwrap();
    }

    pub(crate) fn peek(&self, addr: u64, len: usize) -> Vec<u8> {
        let mut out = vec![0; len];
        memory::copy_from(&self.pt(), &self.mem, addr, &mut out).unwrap();
        out
    }
}

// AArch64 call numbers.
const WRITE: u64 = 64;
const WRITEV: u64 = 66;
const EXIT_GROUP: u64 = 94;
const BRK: u64 = 214;
const MUNMAP: u64 = 215;

/// A pager keeping write-or-execute ranges (design D5 of `node-jit`); with
/// `backing`, it backs their missing pages from frames of its own (far from
/// the world's, never given back), as the kernel's does from its allocator.
/// `pending` is a page of a lazily resumed cell still in its snapshot, its
/// size, and the frame it comes back in.
#[derive(Default)]
pub(crate) struct Ranges {
    pub(crate) wx: WxRanges,
    backing: bool,
    next: u64,
    pub(crate) pending: Option<(u64, PageSize, u64)>,
    /// How many more tries to bring `pending` in find no memory.
    short: u32,
}

std::thread_local! {
    /// Whether the thread of a test holds a volume's lock.
    pub(crate) static VOLUME_HELD: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

impl Frames for Ranges {
    fn alloc(&mut self) -> Option<u64> {
        self.next += FRAME_SIZE;
        Some((1 << 40) + self.next)
    }
    fn alloc_large(&mut self) -> Option<u64> {
        None
    }
    fn free(&mut self, _: u64, _: PageSize) {}
    fn share(&mut self, _: u64, _: PageSize) {}
    fn is_shared(&self, _: u64, _: PageSize) -> bool {
        false
    }
    fn is_shared_run(&self, _: u64, _: u64) -> bool {
        false
    }
}

impl Pager<Aarch64, FakePhysicalMemory> for Ranges {
    fn page_in(
        &mut self,
        pt: &PageTable<Aarch64>,
        mem: &mut FakePhysicalMemory,
        addr: u64,
        _: bool,
    ) -> Paged {
        assert!(
            !VOLUME_HELD.get(),
            "a page brought in under a volume's lock"
        );
        if let Some((virt, size, phys)) = self.pending
            && (virt..virt + size.bytes()).contains(&addr)
        {
            if self.short > 0 {
                self.short -= 1;
                return Paged::NoMemory(size);
            }
            self.pending = None;
            let mut table = || self.alloc();
            pt.map(mem, &mut table, virt, phys, size, user_rw())
                .unwrap();
            return Paged::Done;
        }
        if !self.backing || !self.wx.contains(addr) || pt.translate(mem, addr).is_some() {
            return Paged::Nothing;
        }
        let page = addr & !(FRAME_SIZE - 1);
        let tlb = &mut RecordingTlb::default();
        space::map_anonymous(pt, mem, tlb, self, page, FRAME_SIZE, space::WX_WRITING).unwrap();
        Paged::Done
    }

    fn discard(&mut self, addr: u64, len: u64) {
        self.pending = self
            .pending
            .filter(|&(virt, size, _)| virt < addr || virt + size.bytes() > addr + len);
    }

    fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    fn is_pending(&self, addr: u64) -> bool {
        let owed = |(virt, size, _): (u64, PageSize, u64)| virt..virt + size.bytes();
        self.pending.is_some_and(|page| owed(page).contains(&addr))
    }

    fn wx(&mut self) -> Option<&mut WxRanges> {
        Some(&mut self.wx)
    }
}
const MMAP: u64 = 222;

/// A heap page still in the snapshot of a lazily resumed cell is gone once
/// `brk` gives it back, as one in memory is.
#[test]
fn a_page_still_to_restore_goes_with_the_heap() {
    let mut w = World::new(Arch::Aarch64);
    let (page, top) = (HEAP + FRAME_SIZE, HEAP + 2 * FRAME_SIZE);
    assert_eq!(w.call(BRK, &[top]).0, top as i64);
    let (pt, tlb) = (w.pt(), &mut RecordingTlb::default());
    space::unmap(&pt, &mut w.mem, tlb, &mut w.frames, page, FRAME_SIZE).unwrap();
    let frame = w.frames.alloc().unwrap();
    w.pager.pending = Some((page, PageSize::Small, frame));
    assert_eq!(w.call(MPROTECT, &[0, 0, 0]).0, 0, "an empty range");
    assert_eq!(w.call(BRK, &[page]).0, page as i64);
    assert_eq!(w.call(WRITE, &[1, page, 1]).0, -EFAULT);
}

/// Half of a 2 MiB page still in the snapshot of a lazily resumed cell goes
/// as half of any other: the page is brought in and split, and its other
/// half keeps its bytes.
#[test]
fn half_a_page_still_to_restore_is_unmapped() {
    const HALF: u64 = LARGE_PAGE_SIZE / 2;
    let virt = MMAP_BASE + (1 << 30);
    for start in [virt, virt + HALF] {
        for (nr, args, result) in [
            (MUNMAP, [start, HALF, 0, 0, 0, 0], 0),
            (MPROTECT, [start, HALF, 0, 0, 0, 0], 0),
            (MMAP, [start, HALF, 3, 0x32, u64::MAX, 0], start as i64),
        ] {
            let mut w = World::new(Arch::Aarch64);
            let frame = w.frames.alloc_large().unwrap();
            for half in [frame, frame + HALF] {
                w.mem.write_bytes(half, b"kept");
            }
            w.pager.pending = Some((virt, PageSize::Large, frame));
            assert_eq!(w.call(nr, &args).0, result, "call {nr}");
            let other = 2 * virt + HALF - start;
            assert_eq!(w.peek(other, 4), b"kept", "call {nr}");
            match nr {
                MMAP => assert_eq!(w.peek(start, 4), [0; 4], "new memory"),
                _ => assert_eq!(w.call(WRITE, &[1, start, 1]).0, -EFAULT, "call {nr}"),
            }
        }
    }
}

/// Part of a 2 MiB page is made read only, taken away and made a
/// write-or-execute page, and the rest stays as it was (change
/// `add-bun-workload`). Without memory for the page table that takes, the
/// calls are refused and change nothing.
#[test]
fn part_of_a_large_page_is_changed_and_unmapped() {
    const PAGES: u64 = LARGE_PAGE_SIZE / FRAME_SIZE;
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    for arch in [Arch::Aarch64, Arch::X86_64] {
        let [mmap, munmap, mprotect] = match arch {
            Arch::Aarch64 => [MMAP, MUNMAP, MPROTECT],
            Arch::X86_64 => [9, 11, 10],
        };
        let mut w = World::new(arch);
        let big = w.call(mmap, &[0, LARGE_PAGE_SIZE, 3, anon, u64::MAX, 0]).0 as u64;
        let size = |w: &World| w.pt().translate(&w.mem, big).unwrap().size;
        assert_eq!(size(&w), PageSize::Large);
        w.poke(big + 5 * FRAME_SIZE, b"kept");
        let held = w.frames.outstanding();
        let (part, len) = (big + 4 * FRAME_SIZE, 4 * FRAME_SIZE);
        w.frames.limit = held;
        for (nr, args) in [
            (munmap, vec![part, len]),
            (mprotect, vec![part, len, 1]),
            (mprotect, vec![part, len, 0]),
            (mprotect, vec![part, len, 7]),
            (mmap, vec![part, len, 3, anon | MAP_FIXED, u64::MAX, 0]),
        ] {
            assert_eq!(w.call(nr, &args).0, -ENOMEM, "call {nr} {args:x?}");
            assert_eq!((size(&w), w.frames.outstanding()), (PageSize::Large, held));
            assert!(w.pager.wx.ranges().is_empty());
        }
        w.frames.limit = usize::MAX;
        let page = |w: &World, i: u64| w.pt().translate(&w.mem, big + i * FRAME_SIZE);
        assert_eq!(w.call(mprotect, &[part, len, 1]).0, 0);
        for i in 0..PAGES {
            let writable = page(&w, i).expect("mapped").flags.is_writable();
            assert_eq!(writable, !(4..8).contains(&i), "page {i}");
        }
        assert_eq!(w.peek(big + 5 * FRAME_SIZE, 4), b"kept");
        assert_eq!(w.call(munmap, &[big + 10 * FRAME_SIZE, len]).0, 0);
        assert_eq!(w.call(mprotect, &[big + 20 * FRAME_SIZE, len, 7]).0, 0);
        for i in 0..PAGES {
            let t = page(&w, i);
            assert_eq!(t.is_none(), (10..14).contains(&i), "page {i}");
            let wx = t.is_some_and(|t| t.flags.contains(PageFlags::WRITE_OR_EXEC));
            assert_eq!(wx, (20..24).contains(&i), "page {i}");
        }
        // The 512 parts less the four unmapped, and the table.
        assert_eq!(w.frames.outstanding(), held - 1 + 512 - 4 + 1);
    }
}

/// A page still in the snapshot that finds no memory at the first try, and
/// would at the next: a call that maps, unmaps or changes it is refused,
/// and the page holds what it did.
#[test]
fn a_page_with_no_memory_to_restore_is_not_taken_for_a_hole() {
    const WX: u64 = 7;
    let virt = MMAP_BASE + (1 << 30);
    for (size, nr, args) in [
        (PageSize::Small, MPROTECT, [virt, FRAME_SIZE, 3]),
        (PageSize::Small, MPROTECT, [virt, FRAME_SIZE, WX]),
        (
            PageSize::Small,
            MADVISE,
            [virt, FRAME_SIZE, MADV_WIPEONFORK],
        ),
        (PageSize::Large, MUNMAP, [virt, LARGE_PAGE_SIZE / 2, 0]),
        (PageSize::Large, MPROTECT, [virt, LARGE_PAGE_SIZE / 2, 0]),
    ] {
        let mut w = World::new(Arch::Aarch64);
        w.cell.mmap_next = virt + LARGE_PAGE_SIZE;
        let frame = 2 << 40;
        w.mem.write_bytes(frame, b"kept");
        w.pager.pending = Some((virt, size, frame));
        w.pager.short = 1;
        assert_eq!(w.call(nr, &args).0, -ENOMEM, "call {nr} {args:x?}");
        assert_eq!(w.call(WRITE, &[1, virt, 4]).0, 4, "call {nr} {args:x?}");
        assert_eq!(w.services.console.text(), "kept", "call {nr} {args:x?}");
    }
}

/// A page still in the snapshot needs no memory to be unmapped whole: a
/// cell short of it can give its pages back.
#[test]
fn a_page_with_no_memory_to_restore_can_be_unmapped() {
    let virt = MMAP_BASE + (1 << 30);
    for (nr, prot) in [(MUNMAP, 0), (MPROTECT, 0)] {
        let mut w = World::new(Arch::Aarch64);
        w.pager.pending = Some((virt + FRAME_SIZE, PageSize::Small, 2 << 40));
        w.pager.short = u32::MAX;
        assert_eq!(w.call(nr, &[virt + FRAME_SIZE, FRAME_SIZE, prot]).0, 0);
        w.pager.short = 0;
        assert_eq!(w.call(WRITE, &[1, virt + FRAME_SIZE, 1]).0, -EFAULT);
    }
}

#[test]
fn write_to_stdout_reaches_the_console_and_returns_the_count() {
    let mut w = World::new(Arch::Aarch64);
    w.poke(DATA, b"hello from a cell\n");
    assert_eq!(w.call(WRITE, &[1, DATA, 18]), (18, Outcome::Resume));
    assert_eq!(w.services.console.text(), "hello from a cell\n");
    assert_eq!(w.call(WRITE, &[7, DATA, 1]).0, -EBADF);
}

#[test]
fn bad_pointers_return_efault_and_partial_writes_return_the_count() {
    let mut w = World::new(Arch::Aarch64);
    assert_eq!(w.call(WRITE, &[1, 0xdead_0000, 4]).0, -EFAULT);
    // Starts 4 bytes before the end of the page; the next page is unmapped.
    w.poke(DATA + FRAME_SIZE - 4, b"tail");
    assert_eq!(w.call(WRITE, &[1, DATA + FRAME_SIZE - 4, 300]).0, -EFAULT);
    w.poke(DATA + FRAME_SIZE - 300, &[b'x'; 300]);
    assert_eq!(w.call(WRITE, &[1, DATA + FRAME_SIZE - 300, 600]).0, 256);
    // Output into a read-only page faults too.
    assert_eq!(w.call(160 /* uname */, &[RO]).0, -EFAULT);
}

#[test]
fn writev_gathers_buffers() {
    let mut w = World::new(Arch::Aarch64);
    w.poke(DATA + 0x100, b"ab");
    w.poke(DATA + 0x200, b"cde");
    let mut iov = Vec::new();
    for (base, len) in [(DATA + 0x100, 2u64), (DATA + 0x200, 3)] {
        iov.extend_from_slice(&base.to_le_bytes());
        iov.extend_from_slice(&len.to_le_bytes());
    }
    w.poke(DATA, &iov);
    assert_eq!(w.call(WRITEV, &[2, DATA, 2]).0, 5);
    assert_eq!(w.services.console.text(), "abcde");
}

/// Change `wait-for-promised-room`: a call says all it prints before its
/// first byte, and says so when it ends short of it.
#[test]
fn a_print_says_its_size_first() {
    let mut w = World::new(Arch::Aarch64);
    assert_eq!(w.call(WRITE, &[1, DATA, 600]).0, 600);
    assert_eq!((w.services.expected[0], w.services.less), (600, 0));
    // The second buffer is in no memory: its room goes back.
    let mut iov = Vec::new();
    for (base, len) in [(DATA + 0x100, 300u64), (0xdead_0000, 4000)] {
        iov.extend_from_slice(&base.to_le_bytes());
        iov.extend_from_slice(&len.to_le_bytes());
    }
    w.poke(DATA, &iov);
    w.services.expected.clear();
    assert_eq!(w.call(WRITEV, &[1, DATA, 2]).0, 300);
    assert_eq!(w.services.expected[0], 4300, "both buffers, at once");
    assert_ne!(w.services.less, 0);
    // Nothing of it for a file.
    w.services.expected.clear();
    assert_eq!(w.call(WRITEV, &[7, DATA, 2]).0, -EBADF);
    assert!(w.services.expected.is_empty());
}

#[test]
fn exit_group_reports_the_low_byte() {
    let mut w = World::new(Arch::Aarch64);
    assert_eq!(w.call(EXIT_GROUP, &[0x1_2a]).1, Outcome::Exit(0x2a));
    assert_eq!(w.cell.exit_status, Some(0x2a));
}

#[test]
fn brk_grows_into_zeroed_memory_and_shrinks() {
    let mut w = World::new(Arch::Aarch64);
    assert_eq!(w.call(BRK, &[0]).0, HEAP as i64, "brk(0) returns the break");
    let top = HEAP + 3 * FRAME_SIZE + 10;
    assert_eq!(w.call(BRK, &[top]).0, top as i64);
    assert_eq!(w.peek(top - 16, 16), vec![0; 16]);
    w.poke(HEAP, b"heap");
    assert_eq!(w.call(BRK, &[HEAP + 1]).0, (HEAP + 1) as i64);
    assert!(w.pt().translate(&w.mem, HEAP + FRAME_SIZE).is_none());
    assert_eq!(w.peek(HEAP, 4), b"heap");
    assert_eq!(
        w.call(BRK, &[HEAP - FRAME_SIZE]).0,
        (HEAP + 1) as i64,
        "below the start fails"
    );
}

#[test]
fn mmap_places_large_regions_on_large_pages_and_munmap_frees_them() {
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let small = w.call(MMAP, &[0, 100, 3, anon, u64::MAX, 0]).0 as u64;
    assert_eq!(small, MMAP_BASE);
    let big = w.call(MMAP, &[0, 4 << 20, 3, anon, u64::MAX, 0]).0 as u64;
    assert!(big.is_multiple_of(LARGE_PAGE_SIZE) && big > small);
    assert_eq!(w.pt().translate(&w.mem, big).unwrap().size, PageSize::Large);
    assert_eq!(w.peek(big + (3 << 20), 8), vec![0; 8]);
    let before = w.frames.outstanding();
    assert_eq!(w.call(MUNMAP, &[big, 4 << 20]).0, 0);
    assert_eq!(w.frames.outstanding(), before - 2);
    assert!(w.pt().translate(&w.mem, big).is_none());

    assert_eq!(w.call(MMAP, &[0, 0, 3, anon, u64::MAX, 0]).0, -EINVAL);
    // Files can be mapped now (`add-dynamic-linking`): descriptor 3 is not
    // open.
    assert_eq!(
        w.call(MMAP, &[0, 4096, 3, MAP_PRIVATE, 3, 0]).0,
        -EBADF,
        "files"
    );
    // Writable and executable anonymous memory is a write-or-execute range
    // now, without memory until touched (change `node-jit`).
    let before = w.frames.outstanding();
    let wx = w.call(MMAP, &[0, 4096, 6, anon, u64::MAX, 0]).0 as u64;
    assert!(wx >= MMAP_BASE, "W+X mapped");
    assert!(w.pt().translate(&w.mem, wx).is_none());
    assert_eq!(w.frames.outstanding(), before);
    assert_eq!(
        w.call(MMAP, &[0, u64::MAX - 10, 3, anon, u64::MAX, 0]).0,
        -ENOMEM
    );
    assert_eq!(w.call(MUNMAP, &[small + 1, 10]).0, -EINVAL);
}

/// A `MAP_FIXED` mapping that starts below the first address `mmap` gives
/// and ends past the next: the mappings that follow go after it.
#[test]
fn mmap_goes_on_after_a_fixed_mapping_across_its_first_address() {
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let across = [MMAP_BASE - 4096, 3 * 4096, 3, anon | MAP_FIXED, u64::MAX, 0];
    assert_eq!(w.call(MMAP, &across).0 as u64, MMAP_BASE - 4096);
    let next = w.call(MMAP, &[0, 4096, 3, anon, u64::MAX, 0]).0;
    assert_eq!(next as u64, MMAP_BASE + 2 * 4096);
}

/// What a dynamic loader does with a library (spec `linux-abi`, file
/// mappings): map it whole read-only, map its data over part of it with
/// `MAP_FIXED`, its `.bss` anonymously, and make the gap inaccessible.
/// The pages of a published file are shared by every mapping of the same
/// bytes; writes stay private. A page is told to be of a file while the
/// file's page or the cell's copy of it is there, and no longer once
/// anonymous memory takes its place.
#[test]
fn files_map_privately_and_share_published_pages() {
    let mut w = World::new(Arch::Aarch64);
    let mut lib = vec![b'A'; 4096];
    lib.extend([b'B'; 4096]);
    lib.extend([b'C'; 100]);
    w.fs.put_file(b"/lib/libx.so", &lib).unwrap();
    let read = rhizo_fs::OpenFlags {
        read: true,
        ..Default::default()
    };
    let fd = u64::from(w.fs.open(None, b"/lib/libx.so", read, 0).unwrap());
    let held = |w: &World| w.frames.outstanding() - w.pt().lower_half_tables(&w.mem);
    let before = held(&w);
    w.fs.publish();
    let (ino, _) = w.fs.file_at(b"/lib/libx.so").unwrap();
    for i in 0..3 {
        let page = w.fs.page(ino, i).unwrap();
        w.pages.publish(&page, &mut w.mem, &mut w.frames).unwrap();
    }
    let private = MAP_PRIVATE;
    let base = w.call(MMAP, &[0, 3 * 4096, 1, private, fd, 0]).0 as u64;
    assert_eq!(base, MMAP_BASE);
    assert_eq!(w.peek(base, 2), b"AA");
    assert_eq!(w.peek(base + 4096, 2), b"BB");
    assert_eq!(w.peek(base + 8192 + 98, 4), b"CC\0\0", "zero past the end");
    let phys = |w: &World, at| w.pt().translate(&w.mem, at).unwrap();
    let of_file = |w: &World, at| w.pt().is_file(&w.mem, at);
    assert!(!phys(&w, base).flags.is_writable());
    assert!(of_file(&w, base) && of_file(&w, base + 8192));

    // A second mapping of the same file (another cell loading it) shares.
    let again = w.call(MMAP, &[0, 4096, 5, private, fd, 4096]).0 as u64;
    assert_eq!(again, base + 3 * 4096);
    assert_eq!(phys(&w, again).phys, phys(&w, base + 4096).phys);
    assert!(phys(&w, again).flags.is_executable());

    // Data over the middle page: the same frame, copy-on-write.
    let data = w.call(MMAP, &[base + 4096, 4096, 3, private | MAP_FIXED, fd, 4096]);
    assert_eq!(data.0 as u64, base + 4096);
    let t = phys(&w, base + 4096);
    assert_eq!(t.phys, phys(&w, again).phys);
    assert!(t.flags.contains(PageFlags::COPY_ON_WRITE));
    assert!(of_file(&w, base + 4096));
    assert_eq!(
        w.pt()
            .resolve_write(&mut w.mem, &mut w.frames, &mut w.tlb, base + 4096),
        Ok(true)
    );
    assert!(of_file(&w, base + 4096), "the cell's own copy");
    w.poke(base + 4096, b"mine");
    assert_eq!(w.peek(again, 4), b"BBBB", "the file's page is unchanged");
    // `.bss` over the last page, and an inaccessible gap.
    let bss = w.call(
        MMAP,
        &[
            base + 8192,
            4096,
            3,
            MAP_ANONYMOUS | private | MAP_FIXED,
            u64::MAX,
            0,
        ],
    );
    assert_eq!(bss.0 as u64, base + 8192);
    assert_eq!(w.peek(base + 8192, 2), b"\0\0");
    assert!(!of_file(&w, base + 8192));
    assert_eq!(w.call(MPROTECT, &[base + 4096, 4096, 1]).0, 0);
    assert!(of_file(&w, base + 4096), "other permissions");
    assert_eq!(w.call(MPROTECT, &[base, 4096, 0]).0, 0);
    assert!(w.pt().translate(&w.mem, base).is_none(), "nothing kept");
    assert_eq!(w.call(MPROTECT, &[base, 4096, 3]).0, 0, "reserved");
    assert_eq!(w.peek(base, 2), b"\0\0");

    // What cannot be mapped.
    assert_eq!(w.call(MMAP, &[0, 4096, 1, private, fd, 100]).0, -EINVAL);
    assert_eq!(w.call(MMAP, &[0, 4096, 6, private, fd, 0]).0, -EACCES);
    assert_eq!(w.call(MMAP, &[0, 4096, 1, 1, fd, 0]).0, -ENODEV, "shared");
    assert_eq!(w.call(MMAP, &[0, 4096, 1, private, 99, 0]).0, -EBADF);
    assert_eq!(
        w.call(MMAP, &[0, 4096, 1, private, 0, 0]).0,
        -ENODEV,
        "console"
    );
    let write_only = rhizo_fs::OpenFlags {
        write: true,
        ..Default::default()
    };
    let wo = u64::from(w.fs.open(None, b"/lib/libx.so", write_only, 1).unwrap());
    assert_eq!(w.call(MMAP, &[0, 4096, 1, private, wo, 0]).0, -EACCES);
    assert_eq!(
        w.call(MMAP, &[0, 4096, 1, private | MAP_FIXED, fd, 0]).0,
        -EPERM
    );
    let past = USER_END - 4096;
    assert_eq!(
        w.call(MMAP, &[past, 8192, 1, private | MAP_FIXED, fd, 0]).0,
        -EINVAL
    );

    // The file written: a new mapping has its new bytes, the old ones keep
    // theirs.
    let rw = rhizo_fs::OpenFlags {
        read: true,
        write: true,
        ..Default::default()
    };
    let wfd = w.fs.open(None, b"/lib/libx.so", rw, 2).unwrap();
    w.fs.write(wfd, b"new", Some(4096)).unwrap();
    let fresh = w.call(MMAP, &[0, 4096, 1, private, fd, 4096]).0 as u64;
    assert_eq!(fresh, base + 4 * 4096);
    assert_eq!(w.peek(fresh, 4), b"newB");
    assert_eq!(w.peek(again, 4), b"BBBB");

    // Unmapped and dropped from the cache: every frame is back.
    assert_eq!(w.call(MUNMAP, &[base, 5 * 4096]).0, 0);
    assert!(w.pages.trim(&mut w.frames));
    assert_eq!(held(&w), before);
}

/// The calls coreutils ask before they start (spec `linux-abi`).
#[test]
fn sysinfo_affinity_and_advice() {
    let mut w = World::new(Arch::Aarch64);
    w.services.clock = 5_000_000_000;
    assert_eq!(w.call(179, &[DATA]).0, 0);
    let info = w.peek(DATA, 112);
    assert_eq!(info[..8], 5u64.to_le_bytes(), "uptime");
    assert_eq!(info[104..108], 1u32.to_le_bytes(), "mem_unit");
    assert_eq!(w.call(179, &[RO]).0, -EFAULT);
    assert_eq!(w.call(123, &[0, 128, DATA]).0, 8);
    assert_eq!(w.peek(DATA, 8), 1u64.to_le_bytes(), "one CPU");
    assert_eq!(w.call(123, &[0, 4, DATA]).0, -EINVAL);
    assert_eq!(w.call(223, &[1, 0, 0, 2]).0, 0);
    assert_eq!(w.call(223, &[99, 0, 0, 2]).0, -EBADF);
}

/// Hostile (finding S24): `sysinfo` shows the cell only itself. Its memory
/// is its own limit and use as the kernel reports them (whatever other
/// cells hold), and its processes are its own threads.
#[test]
fn sysinfo_shows_only_the_cell_itself() {
    let mut w = World::new(Arch::Aarch64);
    w.services.memory = 1 << 30;
    // 10 MiB used of a 64 MiB quota.
    w.frames.metered = Some((10 << 8, 64 << 8));
    for _ in 0..2 {
        w.cell
            .threads
            .spawn(rhizo_cell::Registers::default(), 0)
            .unwrap();
    }
    assert_eq!(w.call(179, &[DATA]).0, 0);
    let info = w.peek(DATA, 112);
    let word = |at: usize| u64::from_le_bytes(info[at..at + 8].try_into().unwrap());
    assert_eq!(word(32), 64 << 20, "totalram: the cell's limit");
    assert_eq!(word(40), 54 << 20, "freeram: what it leaves of it");
    assert_eq!(info[80..82], 3u16.to_le_bytes(), "procs: its threads");
    assert_eq!(info[8..32], [0; 24], "no load");
    // Past its limit (memory it inherited from a fork), nothing is free.
    w.frames.metered = Some((9 << 8, 8 << 8));
    assert_eq!(w.call(179, &[DATA]).0, 0);
    assert_eq!(w.peek(DATA + 32, 8), (8u64 << 20).to_le_bytes());
    assert_eq!(w.peek(DATA + 40, 8), [0; 8]);
    // Without a quota: all the memory cells share, less its own use.
    w.frames.metered = None;
    assert_eq!(w.call(179, &[DATA]).0, 0);
    assert_eq!(w.peek(DATA + 32, 8), (1u64 << 30).to_le_bytes());
}

/// Spec `linux-abi`, "Memory of a limited cell" (task 1.7 of
/// `add-cell-hierarchy`): a cell with a 64 MiB limit that took 10 MiB reads
/// 64 MiB total and 54 MiB free, while another domain takes frames from the
/// same allocator and gives them back.
#[test]
fn sysinfo_per_cell() {
    use rhizo_mm::cow::Frames;
    let mut w = World::new(Arch::X86_64);
    w.services.memory = 1 << 30;
    w.frames.metered = Some((10 << 8, 64 << 8));
    let read = |w: &mut World| {
        assert_eq!(w.call(99, &[DATA]).0, 0);
        let info = w.peek(DATA, 112);
        let word = |at: usize| u64::from_le_bytes(info[at..at + 8].try_into().unwrap());
        (word(32), word(40))
    };
    assert_eq!(read(&mut w), (64 << 20, 54 << 20));
    let taken: Vec<u64> = (0..4096).map(|_| w.frames.alloc().unwrap()).collect();
    assert_eq!(
        read(&mut w),
        (64 << 20, 54 << 20),
        "while another domain holds 16 MiB"
    );
    for phys in taken {
        w.frames.free(phys, rhizo_mm::paging::PageSize::Small);
    }
    assert_eq!(read(&mut w), (64 << 20, 54 << 20), "once it gave them back");
}

/// Spec `linux-abi`, "Identifiers per domain": `getpid` is the cell's
/// number in its domain, not the kernel's identifier, and calls naming a
/// process take that number.
#[test]
fn identifiers_come_from_the_domain() {
    let mut w = World::new(Arch::Aarch64);
    w.cell.id = 4711;
    w.cell.pid = 3;
    assert_eq!(w.call(172, &[]).0, 3, "getpid");
    assert_eq!(w.call(121, &[3, DATA]).0, 0, "sched_getparam of itself");
    assert_eq!(
        w.call(121, &[4711, DATA]).0,
        -ESRCH,
        "the kernel's identifier names nothing"
    );
}

/// The calls Node.js makes at start-up and under load (spec `linux-abi`,
/// change `add-node-workload`), with the AArch64 numbers and the x86_64
/// ones.
#[test]
fn node_start_up_calls() {
    for (arch, n) in [
        (Arch::Aarch64, [169, 114, 90, 167, 121, 120, 425]),
        (Arch::X86_64, [96, 229, 125, 157, 143, 145, 425]),
    ] {
        let [
            gettimeofday,
            getres,
            capget,
            prctl,
            getparam,
            getscheduler,
            io_uring,
        ] = n;
        let mut w = World::new(arch);
        w.services.clock = 2_500_000_000;
        // gettimeofday: seconds and microseconds of the realtime clock; an
        // empty time zone.
        w.poke(DATA + 16, &[0xff; 8]);
        assert_eq!(w.call(gettimeofday, &[DATA, DATA + 16]).0, 0);
        let tv = w.peek(DATA, 16);
        assert_eq!(tv[..8], 1_700_000_002u64.to_le_bytes());
        assert_eq!(tv[8..], 500_000u64.to_le_bytes());
        assert_eq!(w.peek(DATA + 16, 8), [0; 8]);
        assert_eq!(w.call(gettimeofday, &[0, 0]).0, 0);
        assert_eq!(w.call(gettimeofday, &[RO, 0]).0, -EFAULT);
        // clock_getres: one nanosecond on every clock clock_gettime reads.
        assert_eq!(w.call(getres, &[1, DATA]).0, 0);
        assert_eq!(
            w.peek(DATA, 16),
            [0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(w.call(getres, &[0, 0]).0, 0);
        assert_eq!(w.call(getres, &[3, DATA]).0, -EINVAL);
        // capget: no capabilities; an unknown version is answered with 3.
        w.poke(DATA, &0x2008_0522u32.to_le_bytes());
        w.poke(DATA + 16, &[0xff; 24]);
        assert_eq!(w.call(capget, &[DATA, DATA + 16]).0, 0);
        assert_eq!(w.peek(DATA + 16, 24), [0; 24]);
        w.poke(DATA, &7u32.to_le_bytes());
        assert_eq!(w.call(capget, &[DATA, DATA + 16]).0, -EINVAL);
        assert_eq!(w.peek(DATA, 4), 0x2008_0522u32.to_le_bytes());
        assert_eq!(w.call(capget, &[RO + 4096 * 64, 0]).0, -EFAULT);
        // prctl: naming a thread is accepted, other options are not known.
        assert_eq!(w.call(prctl, &[15, DATA]).0, 0);
        assert_eq!(w.call(prctl, &[16, DATA]).0, 0);
        assert_eq!(w.call(prctl, &[0x5961_6d61, 0]).0, -EINVAL);
        // The normal policy, priority 0, for the caller or a thread of it.
        w.poke(DATA, &[0xff; 4]);
        assert_eq!(w.call(getparam, &[0, DATA]).0, 0);
        assert_eq!(w.peek(DATA, 4), [0; 4]);
        assert_eq!(w.call(getscheduler, &[5]).0, 0);
        assert_eq!(w.call(getscheduler, &[77]).0, -ESRCH);
        assert_eq!(w.call(getparam, &[-1i64 as u64, DATA]).0, -EINVAL);
        // io_uring is declined on purpose (libuv falls back), unreported.
        assert_eq!(w.call(io_uring, &[256, DATA]).0, -ENOSYS);
        assert_eq!(w.services.log, "", "{arch:?}");
    }
}

#[test]
fn unknown_calls_return_enosys_and_are_reported_once() {
    let mut w = World::new(Arch::Aarch64);
    assert_eq!(w.call(999, &[]).0, -ENOSYS);
    assert_eq!(w.call(999, &[]).0, -ENOSYS);
    assert_eq!(w.call(1 << 40, &[]).0, -ENOSYS);
    assert_eq!(
        w.services.log,
        "cell 5: unimplemented syscall 999\ncell 5: unimplemented syscall 1099511627776\n"
    );
    assert_eq!(
        w.services.console.text(),
        "",
        "kernel messages are not cell output"
    );
}

#[test]
fn x86_64_numbers_and_registers() {
    let mut w = World::new(Arch::X86_64);
    w.poke(DATA, b"x86");
    assert_eq!(w.call(1, &[1, DATA, 3]).0, 3);
    assert_eq!(w.services.console.text(), "x86");
    assert_eq!(w.call(39, &[]).0, 5, "getpid");
    assert_eq!(w.call(158, &[0x1002, 0x7000]).0, 0, "arch_prctl(SET_FS)");
    assert_eq!(w.cell.regs().tls, 0x7000);
    assert_eq!(w.call(158, &[0x1003, DATA]).0, 0, "arch_prctl(GET_FS)");
    assert_eq!(w.peek(DATA, 8), 0x7000u64.to_le_bytes());
    assert_eq!(w.call(16, &[1, 0x5401, 0]).0, -ENOTTY, "ioctl");
    assert_eq!(w.call(231, &[3]).1, Outcome::Exit(3));
    // arch_prctl does not exist on AArch64 (167 is prctl there).
    let mut a = World::new(Arch::Aarch64);
    assert_eq!(a.call(158, &[0x1002, 0]).0, -ENOSYS);
}

#[test]
fn call_numbers_names_and_socket_calls_for_reports() {
    let mut w = World::new(Arch::X86_64);
    w.cell.regs_mut().gpr[0] = 41;
    assert_eq!(Arch::X86_64.call_number(&w.cell), 41);
    assert_eq!(
        format!("{:?}", Arch::X86_64.call_name(41).unwrap()),
        "Socket"
    );
    assert_eq!(
        format!("{:?}", Arch::Aarch64.call_name(63).unwrap()),
        "Read"
    );
    assert!(Arch::X86_64.call_name(9999).is_none());
    assert!(Arch::X86_64.is_socket_call(41));
    assert!(Arch::Aarch64.is_socket_call(206), "sendto");
    assert!(
        !Arch::Aarch64.is_socket_call(63),
        "read is not only for sockets"
    );
    assert!(!Arch::X86_64.is_socket_call(9999));
}

#[test]
fn clocks_uname_random_and_signals() {
    let mut w = World::new(Arch::Aarch64);
    w.services.clock = 3_000_000_123;
    assert_eq!(w.call(113, &[1, DATA]).0, 0);
    assert_eq!(
        w.peek(DATA, 16),
        [3u64.to_le_bytes(), 123u64.to_le_bytes()].concat()
    );
    assert_eq!(w.call(113, &[99, DATA]).0, -EINVAL);

    assert_eq!(w.call(160, &[DATA]).0, 0);
    assert_eq!(&w.peek(DATA, 6), b"Linux\0");
    assert_eq!(&w.peek(DATA + 4 * 65, 8), b"aarch64\0");

    assert_eq!(w.call(278, &[DATA, 300, 0]).0, 300);
    assert_eq!(w.peek(DATA + 299, 2), vec![0xa5, 0]);

    w.poke(DATA, &[0xff; 32]);
    assert_eq!(w.call(134, &[2, 0, DATA, 8]).0, 0, "rt_sigaction");
    assert_eq!(w.peek(DATA, 32), vec![0; 32], "no previous handler");
    assert_eq!(w.call(135, &[0, 0, 0, 8]).0, 0, "rt_sigprocmask");
    assert_eq!(w.call(96, &[DATA]).0, 5, "set_tid_address returns the tid");
}

#[test]
fn yield_and_sleep_become_scheduling_outcomes() {
    let mut w = World::new(Arch::Aarch64);
    w.services.clock = 1_000;
    assert_eq!(w.call(124, &[]), (0, Outcome::Yield), "sched_yield");

    let ts = |sec: i64, nsec: i64| [sec.to_le_bytes(), nsec.to_le_bytes()].concat();
    w.poke(DATA, &ts(0, 20_000_000));
    assert_eq!(
        w.call(101, &[DATA, 0]),
        (0, Outcome::Block),
        "nanosleep 20 ms"
    );
    assert_eq!(w.slept(), Some(20_001_000), "nanosleep 20 ms");
    w.poke(DATA, &ts(2, 0));
    assert_eq!(
        w.call(115, &[1, 1, DATA, 0]),
        (0, Outcome::Block),
        "clock_nanosleep(MONOTONIC, TIMER_ABSTIME)"
    );
    assert_eq!(
        w.slept(),
        Some(2_000_000_000),
        "clock_nanosleep(MONOTONIC, TIMER_ABSTIME)"
    );
    // Realtime is monotonic + 1.7e18 in the fake: an absolute realtime
    // deadline 5 ns after "now" sleeps 5 ns.
    let deadline = 1_700_000_000_000_000_000i64 + 1_000 + 5;
    w.poke(
        DATA,
        &ts(deadline / 1_000_000_000, deadline % 1_000_000_000),
    );
    assert_eq!(w.call(115, &[0, 1, DATA, 0]), (0, Outcome::Block));
    assert_eq!(w.slept(), Some(1_005));

    w.poke(DATA, &ts(0, 1_000_000_000));
    assert_eq!(
        w.call(101, &[DATA, 0]).0,
        -EINVAL,
        "nanoseconds out of range"
    );
    w.poke(DATA, &ts(-1, 0));
    assert_eq!(w.call(101, &[DATA, 0]).0, -EINVAL, "negative seconds");
    assert_eq!(w.call(101, &[0xdead_0000, 0]).0, -EFAULT);
    assert_eq!(w.call(115, &[2, 0, DATA, 0]).0, -EINVAL, "CPU-time clocks");
    // x86_64 numbers.
    let mut x = World::new(Arch::X86_64);
    assert_eq!(x.call(24, &[]).1, Outcome::Yield);
}

#[test]
fn rlimits_report_the_cells_quotas() {
    let mut w = World::new(Arch::Aarch64);
    let limit = |w: &mut World, resource: u64| {
        assert_eq!(w.call(163, &[resource, DATA]).0, 0, "getrlimit");
        u64::from_le_bytes(w.peek(DATA, 8).try_into().unwrap())
    };
    assert_eq!(limit(&mut w, 0), u64::MAX, "no quota: unlimited");
    assert_eq!(limit(&mut w, 7), 1024);
    w.cell.quota = rhizo_cell::quota::Quota {
        memory: 64 << 20,
        cpu_ns: 1_500_000_000,
        files: 32,
        sockets: 4,
    };
    assert_eq!(limit(&mut w, 0), 2, "CPU seconds, rounded up");
    assert_eq!(limit(&mut w, 7), 32);
    assert_eq!(limit(&mut w, 9), 64 << 20);
}

#[test]
fn libc_startup_calls() {
    let mut w = World::new(Arch::Aarch64);
    // mprotect: read-only, then W+X (a write-or-execute page, writing,
    // since `node-jit`), unmapped range refused.
    assert_eq!(w.call(226, &[DATA, 4096, 1]).0, 0);
    assert!(!w.pt().translate(&w.mem, DATA).unwrap().flags.is_writable());
    assert_eq!(w.call(226, &[DATA, 4096, 7]).0, 0);
    let flags = w.pt().translate(&w.mem, DATA).unwrap().flags;
    assert_eq!(flags, space::WX_WRITING);
    assert_eq!(w.call(226, &[0x7000_0000, 4096, 1]).0, -ENOMEM);
    assert_eq!(w.call(226, &[DATA + 1, 4096, 1]).0, -EINVAL);
    assert_eq!(w.call(226, &[DATA, 4096, 3]).0, 0, "writable again");
    // prlimit64(0, RLIMIT_STACK, NULL, &old)
    assert_eq!(w.call(261, &[0, 3, 0, DATA]).0, 0);
    assert_eq!(w.peek(DATA, 8), (8u64 << 20).to_le_bytes());
    assert_eq!(w.call(99, &[DATA, 24]).0, 0, "set_robust_list");
    assert_eq!(w.call(293, &[]).0, -ENOSYS, "rseq declined");
    assert_eq!(w.services.log, "", "declined calls are not reported");
    assert_eq!(w.call(78, &[0, DATA, DATA, 64]).0, -ENOENT, "readlinkat");
    assert_eq!(w.call(174, &[]).0, 0, "getuid");
    // fstat(1) on AArch64: mode at 16 is a character device.
    assert_eq!(w.call(80, &[1, DATA]).0, 0);
    assert_eq!(w.peek(DATA + 16, 4), (0o020_620u32).to_le_bytes());
    assert_eq!(w.call(80, &[5, DATA]).0, -EBADF);
    // newfstatat(1, "", &st, AT_EMPTY_PATH)
    w.poke(DATA + 0x800, &[0]);
    assert_eq!(w.call(79, &[1, DATA + 0x800, DATA, 0x1000]).0, 0);
    let mut x = World::new(Arch::X86_64);
    assert_eq!(x.call(5, &[2, DATA]).0, 0, "fstat on x86_64");
    assert_eq!(x.peek(DATA + 24, 4), (0o020_620u32).to_le_bytes());
}

// File calls (AArch64 numbers).
const OPENAT: u64 = 56;
const CLOSE: u64 = 57;
const READ: u64 = 63;
const LSEEK: u64 = 62;
const AT_FDCWD: u64 = -100i64 as u64;
const ENOTEMPTY: i64 = 39;
const EEXIST: i64 = 17;

/// Puts a NUL-terminated path at `DATA + 0x800` and returns its address.
fn name(w: &mut World, path: &str) -> u64 {
    let mut bytes = path.as_bytes().to_vec();
    bytes.push(0);
    w.poke(DATA + 0x800, &bytes);
    DATA + 0x800
}

/// `close_range` closes a range, or marks it close-on-exec, however far it
/// reaches past what is open, and changes nothing with arguments Linux
/// refuses.
#[test]
fn close_range_closes_or_marks_a_range() {
    const CLOSE_RANGE: u64 = 436;
    for arch in [Arch::Aarch64, Arch::X86_64] {
        let mut w = World::new(arch);
        for _ in 3..20 {
            w.fs.dup(1, 0, false, false).unwrap();
        }
        let open =
            |w: &World| -> Vec<u32> { (0..2000).filter(|&f| w.fs.kind(f).is_ok()).collect() };
        let all: Vec<u32> = (0..20).collect();
        for refused in [[9, 8, 0], [3, 5, 1], [3, 5, 8]] {
            assert_eq!(w.call(CLOSE_RANGE, &refused).0, -EINVAL);
        }
        // Past what is open, and past what can be.
        assert_eq!(w.call(CLOSE_RANGE, &[20, u32::MAX.into(), 0]).0, 0);
        assert_eq!(
            w.call(CLOSE_RANGE, &[u32::MAX.into(), u32::MAX.into(), 0])
                .0,
            0
        );
        assert_eq!(open(&w), all);
        // The kernel takes the low halves only.
        assert_eq!(w.call(CLOSE_RANGE, &[1 << 32 | 5, 1 << 32 | 6, 4]).0, 0);
        let marked: Vec<u32> = (0..20)
            .filter(|&f| w.fs.cloexec(f, None).unwrap())
            .collect();
        assert_eq!((marked, open(&w)), (vec![5, 6], all));
        assert_eq!(w.call(CLOSE_RANGE, &[4, 9, 2]).0, 0);
        assert_eq!(w.call(CLOSE_RANGE, &[12, u32::MAX.into(), 0]).0, 0);
        assert_eq!(open(&w), [0, 1, 2, 3, 10, 11]);
        assert_eq!(w.fs.dup(1, 0, false, false), Ok(4), "the lowest free");
    }
}

#[test]
fn open_write_read_and_close_a_file() {
    let mut w = World::new(Arch::Aarch64);
    let p = name(&mut w, "/notes.txt");
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, 0]).0, -ENOENT);
    let fd = w
        .call(OPENAT, &[AT_FDCWD, p, 0x42 /* O_CREAT|O_RDWR */, 0o644])
        .0;
    assert_eq!(fd, 3);
    assert_eq!(
        w.call(OPENAT, &[AT_FDCWD, p, 0xc2 /* |O_EXCL */]).0,
        -EEXIST
    );
    w.poke(DATA, b"some file text");
    assert_eq!(w.call(WRITE, &[3, DATA, 14]).0, 14);
    assert_eq!(w.call(LSEEK, &[3, 5, 0]).0, 5);
    assert_eq!(w.call(READ, &[3, DATA + 0x100, 100]).0, 9);
    assert_eq!(w.peek(DATA + 0x100, 9), b"file text");
    assert_eq!(w.call(READ, &[3, DATA + 0x100, 100]).0, 0, "end of file");
    assert_eq!(w.call(67 /* pread64 */, &[3, DATA + 0x100, 4, 0]).0, 4);
    assert_eq!(w.peek(DATA + 0x100, 4), b"some");
    assert_eq!(
        w.call(READ, &[3, RO, 4]).0,
        0,
        "at the end nothing is copied"
    );
    assert_eq!(w.call(LSEEK, &[3, 0, 0]).0, 0);
    assert_eq!(
        w.call(READ, &[3, RO, 4]).0,
        -EFAULT,
        "into a read-only page"
    );
    assert_eq!(w.call(LSEEK, &[1, 0, 0]).0, -29, "ESPIPE on the console");
    assert_eq!(w.call(READ, &[0, DATA, 4]).0, 0, "empty standard input");
    assert_eq!(w.call(CLOSE, &[3]).0, 0);
    assert_eq!(w.call(CLOSE, &[3]).0, -EBADF);
    assert_eq!(w.call(READ, &[3, DATA, 4]).0, -EBADF);
}

#[test]
fn large_reads_and_writes_cross_pages() {
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let buf = w.call(MMAP, &[0, 3 * FRAME_SIZE, 3, anon, u64::MAX, 0]).0 as u64;
    let data: Vec<u8> = (0..3 * FRAME_SIZE as usize - 100)
        .map(|i| i as u8)
        .collect();
    w.poke(buf + 50, &data);
    let p = name(&mut w, "big");
    let fd = w.call(OPENAT, &[AT_FDCWD, p, 0x42]).0 as u64;
    assert_eq!(
        w.call(WRITE, &[fd, buf + 50, data.len() as u64]).0,
        data.len() as i64
    );
    w.poke(buf, &vec![0; 3 * FRAME_SIZE as usize]);
    assert_eq!(
        w.call(67, &[fd, buf + 7, data.len() as u64 + 99, 0]).0,
        data.len() as i64
    );
    assert_eq!(w.peek(buf + 7, data.len()), data);
}

#[test]
fn directories_names_and_metadata() {
    let mut w = World::new(Arch::Aarch64);
    let d = name(&mut w, "/work");
    assert_eq!(w.call(34 /* mkdirat */, &[AT_FDCWD, d, 0o755]).0, 0);
    assert_eq!(w.call(49 /* chdir */, &[d]).0, 0);
    assert_eq!(w.call(17 /* getcwd */, &[DATA, 64]).0, 6);
    assert_eq!(w.peek(DATA, 6), b"/work\0");
    assert_eq!(w.call(17, &[DATA, 3]).0, -34, "ERANGE");
    let f = name(&mut w, "a");
    let fd = w.call(OPENAT, &[AT_FDCWD, f, 0x42]).0 as u64;
    w.poke(DATA, b"12345");
    w.call(WRITE, &[fd, DATA, 5]);
    // fstat and newfstatat: regular file of 5 bytes (AArch64 layout).
    assert_eq!(w.call(80, &[fd, DATA]).0, 0);
    assert_eq!(w.peek(DATA + 16, 4), (0o100_644u32).to_le_bytes());
    assert_eq!(w.peek(DATA + 48, 8), 5u64.to_le_bytes());
    let full = name(&mut w, "/work/a");
    assert_eq!(w.call(79, &[AT_FDCWD, full, DATA, 0]).0, 0);
    assert_eq!(w.peek(DATA + 48, 8), 5u64.to_le_bytes());
    // statx (`add-dynamic-linking`): the same, in its own layout.
    assert_eq!(w.call(291, &[AT_FDCWD, full, 0, 0x7ff, DATA]).0, 0);
    assert_eq!(w.peek(DATA + 28, 2), (0o100_644u16).to_le_bytes());
    assert_eq!(w.peek(DATA + 40, 8), 5u64.to_le_bytes());
    // faccessat: exists, but cannot be executed.
    assert_eq!(w.call(48, &[AT_FDCWD, full, 4]).0, 0);
    assert_eq!(w.call(48, &[AT_FDCWD, full, 1]).0, -EACCES);
    let missing = name(&mut w, "/work/none");
    assert_eq!(w.call(291, &[AT_FDCWD, missing, 0, 0x7ff, DATA]).0, -2);
    // getdents64 lists ".", ".." and "a".
    let dot = name(&mut w, ".");
    let dir = w.call(OPENAT, &[AT_FDCWD, dot, 0x4000 /* O_DIRECTORY */]).0 as u64;
    let n = w.call(61, &[dir, DATA, 512]).0;
    assert_eq!(n, 72, "three 24-byte records");
    let rec = w.peek(DATA, n as usize);
    assert_eq!(&rec[48 + 19..48 + 21], b"a\0");
    assert_eq!(rec[48 + 18], 8, "DT_REG");
    assert_eq!(w.call(61, &[dir, DATA, 512]).0, 0, "end of directory");
    // Read in parts, `d_off` goes on from one to the next: `telldir`.
    assert_eq!(w.call(62 /* lseek */, &[dir, 0, 0]).0, 0);
    for off in 1..=3u64 {
        assert_eq!(w.call(61, &[dir, DATA, 24]).0, 24);
        assert_eq!(w.peek(DATA + 8, 8), off.to_le_bytes(), "d_off");
    }
    assert_eq!(w.call(61, &[fd, DATA, 512]).0, -20, "ENOTDIR");
    // rename, then rmdir refuses a non-empty directory.
    let b = name(&mut w, "/work/b");
    let a = DATA + 0x900;
    w.poke(a, b"/work/a\0");
    assert_eq!(w.call(38 /* renameat */, &[AT_FDCWD, a, AT_FDCWD, b]).0, 0);
    assert_eq!(w.call(79, &[AT_FDCWD, a, DATA, 0]).0, -ENOENT);
    let root = name(&mut w, "/work");
    assert_eq!(
        w.call(35 /* unlinkat */, &[AT_FDCWD, root, 0x200]).0,
        -ENOTEMPTY
    );
    let b = name(&mut w, "b");
    assert_eq!(w.call(35, &[AT_FDCWD, b, 0]).0, 0);
    let up = name(&mut w, "/");
    assert_eq!(w.call(49, &[up]).0, 0);
    let root = name(&mut w, "work");
    assert_eq!(w.call(35, &[AT_FDCWD, root, 0x200]).0, 0);
    assert_eq!(
        w.call(276 /* renameat2 */, &[AT_FDCWD, up, AT_FDCWD, up, 2])
            .0,
        -EINVAL
    );
}

/// Spec `linux-abi`, "Renaming without replacing": `RENAME_NOREPLACE` alone
/// among the flags, on both architectures' numbers, and what it costs.
#[test]
fn renameat2_flags() {
    for (arch, nr) in [(Arch::Aarch64, 276), (Arch::X86_64, 316)] {
        let mut w = World::new(arch);
        w.fs.put_file(b"/a", b"one").unwrap();
        w.fs.put_file(b"/b", b"two").unwrap();
        let (a, b, long) = (DATA + 0x900, DATA + 0x910, DATA + 0x920);
        w.poke(a, b"/a\0");
        w.poke(b, b"/b\0");
        w.poke(long, b"/a longer name\0");
        let mut rename = |from, to, flags| {
            let args = [AT_FDCWD, from, AT_FDCWD, to, flags];
            let before = w.frames.kernel;
            (w.call(nr, &args).0, w.frames.kernel as i64 - before as i64)
        };
        // Exchange, whiteout, both, and unknown ones.
        for flags in [2, 4, 3, 5, 8, 1 << 32, 1 << 63] {
            assert_eq!(rename(a, b, flags), (-EINVAL, 0), "{flags:#x}");
        }
        assert_eq!(rename(a, b, 1), (-EEXIST, 0));
        assert_eq!(rename(a, 8, 1), (-EFAULT, 0));
        assert_eq!(rename(a, long, 1).0, 0);
        assert_eq!(rename(a, b, 1), (-ENOENT, 0));
        assert_eq!(rename(b, long, 0).0, 0, "without it, replaced");
        assert!(w.fs.stat(None, b"/b").is_err());
        assert_eq!(w.fs.stat(None, b"/a longer name").unwrap().size, 3);
    }
}

/// `openat` with `O_CREAT` where a directory is, or with a slash after the
/// name, makes and opens nothing. The answers are Linux's (6.18), from a C
/// program with these paths and flags.
#[test]
fn openat_creates_no_directory() {
    const EISDIR: i64 = 21;
    const CREAT: u64 = 0x40;
    const EXCL: u64 = 0x80;
    const DIRECTORY: u64 = 0x4000;
    const PATH: u64 = 0x20_0000;
    let mut w = World::new(Arch::Aarch64);
    w.fs.put_file(b"/d/f", b"kept").unwrap();
    let mut open = |path: &str, flags| {
        let p = name(&mut w, path);
        let got = w.call(OPENAT, &[AT_FDCWD, p, flags]).0;
        if got >= 0 {
            assert_eq!(w.call(CLOSE, &[got as u64]).0, 0);
        }
        got.min(0)
    };
    for (path, create, exclusive) in [
        ("d", -EISDIR, -EEXIST),
        ("d/", -EISDIR, -EISDIR),
        ("d/.", -EISDIR, -EEXIST),
        (".", -EISDIR, -EEXIST),
        ("..", -EISDIR, -EEXIST),
        ("/", -EISDIR, -EEXIST),
        ("d/f", 0, -EEXIST),
        ("d/f/", -EISDIR, -EISDIR),
        ("d/new/", -EISDIR, -EISDIR),
        ("no/x", -ENOENT, -ENOENT),
        ("no/x/", -ENOENT, -ENOENT),
    ] {
        assert_eq!(open(path, CREAT), create, "{path}");
        assert_eq!(open(path, CREAT | 2), create, "{path}, to write");
        assert_eq!(open(path, CREAT | EXCL), exclusive, "{path}, new");
        assert_eq!(
            open(path, CREAT | DIRECTORY),
            -EINVAL,
            "{path}, O_DIRECTORY"
        );
    }
    // `O_PATH` leaves the flags that make a file out.
    assert_eq!(open("d", PATH | CREAT | EXCL | DIRECTORY), 0);
    assert_eq!(open("d/new", PATH | CREAT), -ENOENT);
    assert_eq!(open("d", 0), 0);
}

/// A descriptor opened with `O_PATH` names a file or directory and gives no
/// input or output on it: the same in a fork, in a cell read back from its
/// snapshot's files, and in views. The answers are Linux's (6.18), from a C
/// program with these calls.
#[test]
fn o_path_names_a_file_without_input_or_output() {
    const PATH: u64 = 0x20_0000;
    const DIRECTORY: u64 = 0x4000;
    const ENOTDIR: i64 = 20;
    let mut w = World::new(Arch::Aarch64);
    w.fs.put_file(b"/own/f", b"hello").unwrap();
    w.fs.put_file(b"/shared/f", b"hello").unwrap();
    let copy = w.fs.snapshot(b"/own").unwrap();
    w.fs.mount_snapshot(b"/copy", &copy).unwrap();
    struct Alone(std::sync::Mutex<rhizo_fs::Tables>);
    impl rhizo_fs::Lock for Alone {
        fn with(&self, f: &mut dyn FnMut(&mut rhizo_fs::Tables)) {
            f(&mut self.0.lock().unwrap())
        }
    }
    let _volume =
        w.fs.share(b"/shared", |t| Box::new(Alone(t.into())))
            .unwrap();
    for tree in ["/own", "/copy", "/shared"] {
        for (path, dir) in [(tree.to_string(), true), (format!("{tree}/f"), false)] {
            // The access mode says nothing, in a read-only view either.
            for flags in [PATH, PATH | 2, PATH | 3 | 0x400 | 0x800] {
                let p = name(&mut w, &path);
                let fd = w.call(OPENAT, &[AT_FDCWD, p, flags]).0;
                assert!(fd >= 0, "{path}: {fd}");
                no_input_or_output(&mut w, fd as u64, &path);
                assert_eq!(w.call(CLOSE, &[fd as u64]).0, 0);
            }
            let p = name(&mut w, &path);
            let fd = w.call(OPENAT, &[AT_FDCWD, p, PATH]).0 as u64;
            // Its name, for the calls that take a directory.
            let f = name(&mut w, "f");
            let below = w.call(OPENAT, &[fd, f, 0]).0;
            if dir {
                assert_eq!(w.call(READ, &[below as u64, DATA, 9]).0, 5, "{path}");
                assert_eq!(w.call(CLOSE, &[below as u64]).0, 0);
            } else {
                assert_eq!(below, -ENOTDIR, "{path}");
            }
            // A duplicate, and what a fork has.
            let dup = w.call(23, &[fd]).0 as u64;
            assert_eq!(w.call(CLOSE, &[fd]).0, 0);
            no_input_or_output(&mut w, dup, &path);
            let fork = w.fs.clone();
            let parent = core::mem::replace(&mut w.fs, fork);
            no_input_or_output(&mut w, dup, &path);
            w.fs = parent;
            // Live views come back when they are attached, not decoded.
            if tree != "/shared" {
                let mut bytes = Vec::new();
                w.fs.encode(&mut bytes);
                let back = rhizo_fs::Fs::decode(&bytes).unwrap();
                let source = core::mem::replace(&mut w.fs, back);
                no_input_or_output(&mut w, dup, &path);
                w.fs = source;
            }
            assert_eq!(w.call(CLOSE, &[dup]).0, 0);
        }
    }
    let mut open = |path: &str, flags| {
        let p = name(&mut w, path);
        w.call(OPENAT, &[AT_FDCWD, p, flags]).0
    };
    // The copy generation, which the kernel makes as it is opened.
    let fd = open("/run/rhizo/generation", PATH | 2);
    assert!(fd >= 0, "{fd}");
    assert_eq!(open("/no", PATH), -ENOENT);
    assert_eq!(open("/own/f", PATH | DIRECTORY), -ENOTDIR);
    assert_eq!(open("/own/f/", PATH), -ENOTDIR);
    no_input_or_output(&mut w, fd as u64, "generation");
}

/// What `fd`, opened with `O_PATH` on a file or directory, answers.
fn no_input_or_output(w: &mut World, fd: u64, what: &str) {
    const DATA_IOV: u64 = DATA + 0x400;
    w.poke(DATA_IOV, &[DATA.to_le_bytes(), 4u64.to_le_bytes()].concat());
    w.poke(DATA_IOV + 16, &1u32.to_le_bytes());
    let calls: [(&str, u64, &[u64]); 19] = [
        ("read", 63, &[fd, DATA, 4]),
        ("read nothing", 63, &[fd, DATA, 0]),
        ("write", 64, &[fd, DATA, 4]),
        ("readv", 65, &[fd, DATA_IOV, 1]),
        ("writev", 66, &[fd, DATA_IOV, 1]),
        ("pread64", 67, &[fd, DATA, 4, 0]),
        ("pwrite64", 68, &[fd, DATA, 4, 0]),
        ("lseek", 62, &[fd, 0, 1]),
        ("ftruncate", 46, &[fd, 0]),
        ("fchmod", 52, &[fd, 0o644]),
        ("ioctl TCGETS", 29, &[fd, 0x5401, DATA]),
        ("ioctl FIONBIO", 29, &[fd, 0x5421, DATA_IOV + 16]),
        ("ioctl FIOCLEX", 29, &[fd, 0x5451]),
        ("mmap", MMAP, &[0, 4096, 1, 2, fd, 0]),
        ("fsync", 82, &[fd]),
        ("fadvise64", 223, &[fd, 0, 0, 0]),
        ("getdents64", 61, &[fd, DATA, 512]),
        ("F_SETFL", 25, &[fd, 4, 0x400]),
        ("F_GETLK", 25, &[fd, 5, DATA]),
    ];
    for (call, nr, args) in calls {
        assert_eq!(w.call(nr, args).0, -EBADF, "{call} on {what}");
    }
    let ep = w.call(20 /* epoll_create1 */, &[0]).0 as u64;
    assert_eq!(w.call(21, &[ep, 1, fd, DATA_IOV]).0, -EBADF, "epoll_ctl");
    assert_eq!(w.call(CLOSE, &[ep]).0, 0);
    // `ppoll` for input and output says `POLLNVAL`; `pselect6` nothing.
    let entry = fd | 5 << 32;
    w.poke(DATA, &entry.to_le_bytes());
    w.poke(DATA + 16, &[0; 16]);
    assert_eq!(w.call(73, &[DATA, 1, DATA + 16, 0]).0, 1, "ppoll on {what}");
    assert_eq!(w.peek(DATA + 6, 2), [0x20, 0]);
    w.poke(DATA, &(1u64 << fd).to_le_bytes());
    let select = w.call(72, &[fd + 1, DATA, 0, 0, DATA + 16, 0]).0;
    assert_eq!(select, 0, "pselect6 on {what}");
    // What only names it works.
    assert_eq!(w.call(80, &[fd, DATA]).0, 0, "fstat on {what}");
    let mode: u32 = match what {
        "/own" | "/copy" | "/shared" => 0o040_755,
        _ => 0o100_644,
    };
    assert_eq!(w.peek(DATA + 16, 4), mode.to_le_bytes(), "mode of {what}");
    assert_eq!(w.call(25, &[fd, 3]).0, 0x20_0000, "F_GETFL on {what}");
    assert_eq!(w.call(25, &[fd, 2, 1]).0, 0, "F_SETFD on {what}");
    assert_eq!(w.call(25, &[fd, 1]).0, 1, "F_GETFD on {what}");
}

/// Entries `getdents64` could not hand over (`EFAULT`) are in the next
/// answer.
#[test]
fn getdents64_keeps_the_entries_it_could_not_write() {
    let mut w = World::new(Arch::Aarch64);
    w.fs.put_file(b"/d/a", b"").unwrap();
    let d = name(&mut w, "/d");
    let dir = w.call(OPENAT, &[AT_FDCWD, d, 0x4000 /* O_DIRECTORY */]).0 as u64;
    assert_eq!(w.call(61, &[dir, DATA, 24]).0, 24, "`.` alone");
    assert_eq!(w.call(61, &[dir, 8, 512]).0, -EFAULT);
    assert_eq!(w.call(61, &[dir, DATA, 512]).0, 48, "`..` and `a`");
    assert_eq!(w.peek(DATA + 24 + 19, 2), b"a\0");
}

/// A `getdents64` that cannot write its answer changes nothing: not what
/// the cell's memory counts, nor its place among the names, which an entry
/// removed before it does not move.
#[test]
fn getdents64_that_faults_keeps_its_place_and_the_count() {
    let mut w = World::new(Arch::Aarch64);
    for f in [&b"/d/a"[..], b"/d/b", b"/d/c"] {
        w.fs.put_file(f, b"").unwrap();
    }
    let d = name(&mut w, "/d");
    let dir = w.call(OPENAT, &[AT_FDCWD, d, 0x4000 /* O_DIRECTORY */]).0 as u64;
    assert_eq!(w.call(61, &[dir, DATA, 72]).0, 72, "`.`, `..` and `a`");
    let held = w.frames.kernel;
    for _ in 0..100 {
        assert_eq!(w.call(61, &[dir, 8, 24]).0, -EFAULT);
        assert_eq!(w.frames.kernel, held);
    }
    let a = name(&mut w, "/d/a");
    assert_eq!(w.call(35 /* unlinkat */, &[AT_FDCWD, a, 0]).0, 0);
    assert_eq!(w.call(61, &[dir, DATA, 512]).0, 48, "`b` and `c`");
    assert_eq!(w.peek(DATA + 19, 2), b"b\0");
}

#[test]
fn descriptors_dup_and_fcntl() {
    let mut w = World::new(Arch::Aarch64);
    let p = name(&mut w, "/f");
    let fd = w.call(OPENAT, &[AT_FDCWD, p, 0x42]).0 as u64;
    w.poke(DATA, b"abcdef");
    w.call(WRITE, &[fd, DATA, 6]);
    w.call(LSEEK, &[fd, 0, 0]);
    let copy = w.call(23 /* dup */, &[fd]).0 as u64;
    assert_eq!(copy, 4);
    assert_eq!(w.call(READ, &[fd, DATA, 2]).0, 2);
    assert_eq!(w.call(READ, &[copy, DATA, 2]).0, 2);
    assert_eq!(w.peek(DATA, 2), b"cd", "the offset is shared");
    assert_eq!(w.call(24 /* dup3 */, &[fd, fd, 0]).0, -EINVAL);
    assert_eq!(w.call(24, &[fd, 1, 0x8_0000]).0, 1, "dup3 over stdout");
    assert_eq!(w.call(25 /* fcntl */, &[1, 1 /* F_GETFD */]).0, 1);
    assert_eq!(w.call(WRITE, &[1, DATA, 2]).0, 2);
    assert_eq!(w.services.console.text(), "", "stdout now goes to the file");
    assert_eq!(w.call(25, &[fd, 3 /* F_GETFL */]).0, 2, "O_RDWR");
    assert_eq!(w.call(25, &[fd, 4 /* F_SETFL */, 0x400]).0, 0);
    assert_eq!(w.call(25, &[fd, 3]).0, 0x402);
    assert_eq!(w.call(25, &[fd, 0 /* F_DUPFD */, 10]).0, 10);
    assert_eq!(w.call(25, &[fd, 99]).0, -EINVAL);
    assert_eq!(w.call(25, &[77, 3]).0, -EBADF);
    assert_eq!(w.call(46 /* ftruncate */, &[fd, 2]).0, 0);
    assert_eq!(w.call(80, &[fd, DATA]).0, 0);
    assert_eq!(w.peek(DATA + 48, 8), 2u64.to_le_bytes());
    assert_eq!(w.call(46, &[0, 2]).0, -EINVAL, "not a file");
    assert_eq!(w.call(82 /* fsync */, &[fd]).0, 0);
    assert_eq!(w.call(82, &[77]).0, -EBADF);
}

#[test]
fn ioctl_sets_non_blocking_and_close_on_exec() {
    const IOCTL: u64 = 16;
    const FCNTL: u64 = 72;
    let mut w = World::new(Arch::X86_64);
    let p = name(&mut w, "/x");
    let fd = w
        .call(2 /* open */, &[p, 0x42 /* O_CREAT|O_RDWR */, 0o644])
        .0 as u64;
    w.poke(DATA, &1u32.to_le_bytes());
    assert_eq!(w.call(IOCTL, &[fd, 0x5421 /* FIONBIO */, DATA]).0, 0);
    assert_eq!(w.call(FCNTL, &[fd, 3 /* F_GETFL */]).0, 0x802, "O_NONBLOCK");
    w.poke(DATA, &0u32.to_le_bytes());
    assert_eq!(w.call(IOCTL, &[fd, 0x5421, DATA]).0, 0);
    assert_eq!(w.call(FCNTL, &[fd, 3]).0, 2, "blocking again");
    assert_eq!(w.call(IOCTL, &[fd, 0x5421, 0xdead_0000]).0, -EFAULT);
    assert_eq!(w.call(IOCTL, &[fd, 0x5451 /* FIOCLEX */, 0]).0, 0);
    assert_eq!(w.call(FCNTL, &[fd, 1 /* F_GETFD */]).0, 1);
    assert_eq!(w.call(IOCTL, &[fd, 0x5450 /* FIONCLEX */, 0]).0, 0);
    assert_eq!(w.call(FCNTL, &[fd, 1]).0, 0);
    assert_eq!(w.call(IOCTL, &[77, 0x5451, 0]).0, -EBADF);
    assert_eq!(w.call(IOCTL, &[77, 0x5421, DATA]).0, -EBADF);
    assert_eq!(w.call(IOCTL, &[fd, 0x5401 /* TCGETS */, DATA]).0, -ENOTTY);
}

#[test]
fn x86_64_path_calls() {
    let mut w = World::new(Arch::X86_64);
    let p = name(&mut w, "/x");
    let fd = w
        .call(2 /* open */, &[p, 0x41 /* O_CREAT|O_WRONLY */, 0o644])
        .0;
    assert_eq!(fd, 3);
    w.poke(DATA, b"xyz");
    assert_eq!(w.call(1, &[3, DATA, 3]).0, 3);
    assert_eq!(w.call(0 /* read */, &[3, DATA, 3]).0, -EBADF, "write-only");
    assert_eq!(w.call(4 /* stat */, &[p, DATA]).0, 0);
    assert_eq!(w.peek(DATA + 24, 4), (0o100_644u32).to_le_bytes());
    assert_eq!(w.peek(DATA + 48, 8), 3u64.to_le_bytes());
    assert_eq!(w.call(33 /* dup2 */, &[3, 3]).0, 3);
    assert_eq!(w.call(33, &[9, 3]).0, -EBADF);
    let d = name(&mut w, "/d");
    assert_eq!(w.call(83 /* mkdir */, &[d, 0o755]).0, 0);
    assert_eq!(w.call(83, &[d, 0o755]).0, -EEXIST);
    let dir = w.call(2, &[d, 0x1_0000 /* O_DIRECTORY */]).0;
    assert_eq!(dir, 4);
    assert_eq!(
        w.call(1, &[4, DATA, 3]).0,
        -EBADF,
        "a directory is read-only"
    );
    assert_eq!(w.call(84 /* rmdir */, &[d]).0, 0);
    let (from, to) = (DATA + 0xa00, DATA + 0x900);
    w.poke(from, b"/x\0");
    w.poke(to, b"/y\0");
    assert_eq!(w.call(82 /* rename */, &[from, to]).0, 0);
    assert_eq!(w.call(21 /* access */, &[to, 0]).0, 0);
    assert_eq!(w.call(87 /* unlink */, &[to]).0, 0);
    assert_eq!(w.call(21, &[to, 0]).0, -ENOENT);
    // A path that never ends faults.
    assert_eq!(w.call(2, &[0xdead_0000, 0]).0, -EFAULT);
}

#[test]
fn file_writes_stop_when_the_kernel_refuses_memory() {
    let mut w = World::new(Arch::Aarch64);
    let p = name(&mut w, "/f");
    let fd = w.call(OPENAT, &[AT_FDCWD, p, 0x42]).0 as u64;
    w.services.room = Some(4096 + rhizo_fs::SLOT_COST);
    w.poke(DATA, &[1; 4000]);
    assert_eq!(w.call(WRITE, &[fd, DATA, 4000]).0, 4000);
    assert_eq!(w.call(WRITE, &[fd, DATA, 4000]).0, -28, "ENOSPC");
    w.services.room = Some(100);
    assert_eq!(w.call(WRITE, &[fd, DATA, 4000]).0, -28);
    assert_eq!(w.call(80, &[fd, DATA + 0x800]).0, 0);
    assert_eq!(
        w.peek(DATA + 0x800 + 48, 8),
        4000u64.to_le_bytes(),
        "nothing more written"
    );
}

/// Design D4 of `add-cell-hierarchy`: file blocks and names, sockets and
/// thread records count against the cell's memory while it holds them.
#[test]
fn files_sockets_and_threads_are_metered() {
    let mut w = World::new(Arch::Aarch64);
    let block = rhizo_fs::BLOCK as u64;
    w.frames.kernel_limit = 2 * block;
    let p = name(&mut w, "/f");
    let fd = w.call(OPENAT, &[AT_FDCWD, p, 0x42]).0 as u64;
    let named = rhizo_fs::NAME_COST + 1;
    assert_eq!(w.frames.kernel, named, "only the name is counted");
    w.poke(DATA, &[1; 4000]);
    assert_eq!(w.call(WRITE, &[fd, DATA, 4000]).0, 4000);
    let held = named + block + rhizo_fs::SLOT_COST;
    assert_eq!(w.frames.kernel, held);
    assert_eq!(w.call(WRITE, &[fd, DATA, 96]).0, 96, "same block");
    assert_eq!(w.call(WRITE, &[fd, DATA, 4000]).0, -28, "ENOSPC");
    assert_eq!(w.frames.kernel, held, "a refusal counts nothing");
    assert_eq!(w.call(CLOSE, &[fd]).0, 0);
    let p = name(&mut w, "/f");
    assert_eq!(w.call(35 /* unlinkat */, &[AT_FDCWD, p, 0]).0, 0);
    assert_eq!(w.frames.kernel, 0, "everything given back");
    assert_eq!(w.call(198 /* socket */, &[2, 1, 0]).0, -ENOMEM, "too big");
    w.frames.kernel_limit = u64::MAX;
    let s = w.call(198, &[2, 1, 0]).0 as u64;
    assert_eq!(w.frames.kernel, rhizo_net::SOCKET_BYTES);
    assert_eq!(w.call(CLOSE, &[s]).0, 0);
    assert_eq!(w.frames.kernel, 0);
    assert!(w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, 0, 0]).0 > 0);
    assert_eq!(
        w.frames.kernel,
        size_of::<rhizo_cell::threads::Thread>() as u64
    );
}

/// Design D2 of `meter-unmetered-memory`: a pipe counts its capacity
/// against the cell's memory from `pipe2` to the close of its last end,
/// and a pipe past the limit is refused with `ENOMEM`.
#[test]
fn pipes_are_metered() {
    const PIPE2: u64 = 59;
    let mut w = World::new(Arch::Aarch64);
    w.frames.kernel_limit = crate::PIPE_BYTES;
    assert_eq!(w.call(PIPE2, &[DATA, 0]).0, 0);
    assert_eq!(w.frames.kernel, crate::PIPE_BYTES);
    assert_eq!(w.call(PIPE2, &[DATA + 8, 0]).0, -ENOMEM, "past the limit");
    assert_eq!(
        w.frames.kernel,
        crate::PIPE_BYTES,
        "a refusal counts nothing"
    );
    let ends = w.peek(DATA, 8);
    let (r, wr) = (
        u64::from(u32::from_le_bytes(ends[..4].try_into().unwrap())),
        u64::from(u32::from_le_bytes(ends[4..].try_into().unwrap())),
    );
    assert_eq!(w.call(23 /* dup */, &[wr]).0 as u64, wr + 1);
    for fd in [r, wr] {
        assert_eq!(w.call(CLOSE, &[fd]).0, 0);
        assert_eq!(w.frames.kernel, crate::PIPE_BYTES, "an end is still open");
    }
    assert_eq!(w.call(CLOSE, &[wr + 1]).0, 0);
    assert_eq!(w.frames.kernel, 0, "given back with the last end");
    assert_eq!(w.call(PIPE2, &[DATA, 0]).0, 0, "room again");
    w.frames.kernel_limit = 2 * crate::PIPE_BYTES;
    assert_eq!(w.call(PIPE2, &[0, 0]).0, -EFAULT);
    assert_eq!(
        w.frames.kernel,
        crate::PIPE_BYTES,
        "a bad address counts nothing"
    );
}

/// Finding S30: with the memory no reservation holds exhausted by others
/// (the kernel refuses every `can_store`), a cell with a memory limit
/// still makes a file, writes it, makes a socket and sends on it, and
/// starts a thread, within its limit; a cell without one is refused.
#[test]
fn a_reserved_cell_stores_within_its_limit_when_the_kernel_is_short() {
    for limited in [false, true] {
        let mut w = World::new(Arch::Aarch64);
        w.services.room = Some(0);
        if limited {
            w.frames.metered = Some((0, 1024));
        }
        let p = name(&mut w, "/f");
        let fd = w.call(OPENAT, &[AT_FDCWD, p, 0x42]).0;
        if !limited {
            assert!(fd < 0, "{fd}: the kernel had no memory");
            continue;
        }
        let fd = fd as u64;
        w.poke(DATA, &[1; 4000]);
        assert_eq!(w.call(WRITE, &[fd, DATA, 4000]).0, 4000);
        assert_eq!(w.call(WRITE, &[fd, DATA, 96]).0, 96, "same block");
        let s = w.call(198 /* socket */, &[2, 2, 0]).0;
        assert!(s >= 0, "{s}");
        let to = [2u8, 0, 0x1f, 0x90, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        w.poke(DATA + 0xc00, &to);
        let sent = w.call(
            206, /* sendto */
            &[s as u64, DATA, 8, 0, DATA + 0xc00, 16],
        );
        assert_eq!(sent.0, 8);
        assert!(w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, 0, 0]).0 > 0);
    }
}

/// Spec `cells`, "A limit answers for its cell": past its limit a cell is
/// refused without the kernel being asked for memory, and over pages of its
/// own only past the whole limit, those pages in place; within it, it gets what
/// it asks for with no other memory left. Without a limit the kernel is asked.
#[test]
fn a_limit_answers_for_its_cell() {
    const MIB: u64 = 1 << 20;
    let map = |w: &mut World, at, len, fixed| {
        let flags = MAP_PRIVATE | MAP_ANONYMOUS | fixed;
        w.call(MMAP, &[at, len, 3, flags, u64::MAX, 0]).0
    };
    let mut w = World::new(Arch::Aarch64);
    w.frames.metered = Some((0, MIB / 4096));
    w.services.room = Some(0);
    let at = map(&mut w, 0, 4096, 0);
    assert!(at > 0, "{at}: within its limit");
    let at = at as u64;
    w.poke(at, b"kept");
    w.services.room = Some(8 * MIB);
    let end = w.call(BRK, &[0]).0 as u64;
    for _ in 0..3 {
        assert_eq!(map(&mut w, 0, 2 * MIB, 0), -ENOMEM);
        assert_eq!(w.call(BRK, &[end + 2 * MIB]).0 as u64, end);
        assert_eq!(map(&mut w, at, 2 * MIB, MAP_FIXED), -ENOMEM);
    }
    assert_eq!(w.services.room, Some(8 * MIB), "the kernel was not asked");
    // And with no other memory left either.
    w.services.room = Some(0);
    assert_eq!(map(&mut w, 0, 2 * MIB, 0), -ENOMEM);
    assert_eq!(w.frames.over_limit, 10, "each time by the limit");
    w.services.room = Some(8 * MIB);
    assert_eq!(w.peek(at, 4), b"kept");

    w.frames.metered = None;
    assert!(map(&mut w, 0, 4096, 0) > 0);
    assert_eq!(w.services.room, Some(8 * MIB - 4096), "it is now");
}

#[test]
fn select_without_descriptors_sleeps() {
    let mut w = World::new(Arch::X86_64);
    w.services.clock = 500;
    let tv = [0i64.to_le_bytes(), 1000i64.to_le_bytes()].concat(); // 1 ms
    w.poke(DATA, &tv);
    assert_eq!(
        w.call(23, &[0, 0, 0, 0, DATA]),
        (0, Outcome::Block),
        "select"
    );
    assert_eq!(w.slept(), Some(1_000_500), "select");
    let ts = [0i64.to_le_bytes(), 2000i64.to_le_bytes()].concat(); // 2 us
    w.poke(DATA, &ts);
    assert_eq!(
        w.call(270, &[0, 0, 0, 0, DATA, 0]),
        (0, Outcome::Block),
        "pselect6"
    );
    assert_eq!(w.slept(), Some(2_500), "pselect6");
    // With descriptors it waits on them (spec change `add-sockets-and-poll`):
    // standard input reads as empty, so it is ready at once.
    w.poke(DATA + 16, &1u64.to_le_bytes());
    assert_eq!(
        w.call(23, &[1, DATA + 16, 0, 0, DATA]),
        (1, Outcome::Resume),
        "descriptors"
    );
    assert_eq!(w.call(23, &[0, 0, 0, 0, 0]).0, -EINVAL, "no timeout");
    w.poke(
        DATA,
        &[0i64.to_le_bytes(), 1_000_000i64.to_le_bytes()].concat(),
    );
    assert_eq!(
        w.call(23, &[0, 0, 0, 0, DATA]).0,
        -EINVAL,
        "microseconds out of range"
    );
    let mut a = World::new(Arch::Aarch64);
    a.poke(DATA, &ts);
    assert_eq!(
        a.call(72, &[0, 0, 0, 0, DATA, 0]),
        (0, Outcome::Block),
        "aarch64 pselect6"
    );
    assert_eq!(a.slept(), Some(2_000), "aarch64 pselect6");
}

// --- Threads (spec `threads`) ----------------------------------------------

// AArch64 numbers.
const CLONE: u64 = 220;
const CLONE3: u64 = 435;
const EXIT: u64 = 93;
const FUTEX: u64 = 98;
const GETTID: u64 = 178;
const GETPID: u64 = 172;
const SET_TID_ADDRESS: u64 = 96;
const MPROTECT: u64 = 226;
/// The flags glibc's `pthread_create` passes.
const PTHREAD_FLAGS: u64 =
    0x100 | 0x200 | 0x400 | 0x800 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x10_0000 | 0x20_0000;
const CLONE_CHILD_SETTID: u64 = 0x100_0000;
const FUTEX_WAIT: u64 = 0;
const FUTEX_WAKE: u64 = 1;
const FUTEX_REQUEUE: u64 = 3;
const FUTEX_CMP_REQUEUE: u64 = 4;
const FUTEX_WAIT_BITSET: u64 = 9;
const FUTEX_WAKE_BITSET: u64 = 10;
const PRIVATE: u64 = 128;
const CLOCK_REALTIME: u64 = 256;
const EAGAIN_: i64 = 11;
const ETIMEDOUT_: i64 = 110;

impl World {
    /// Makes thread `tid` the current one, as the kernel's scheduling would.
    fn switch_to(&mut self, tid: u32) {
        for _ in 0..self.cell.threads.len() {
            if self.cell.threads.current().tid == tid {
                return;
            }
            assert!(
                self.cell.threads.next(self.services.clock),
                "nothing can run"
            );
        }
        assert_eq!(
            self.cell.threads.current().tid,
            tid,
            "thread {tid} cannot run"
        );
    }

    fn thread(&mut self, tid: u32) -> &rhizo_cell::threads::Thread {
        self.cell.threads.get_mut(tid).expect("thread exists")
    }
}

#[test]
fn clone_creates_a_thread_like_pthread_create() {
    let mut w = World::new(Arch::Aarch64);
    w.cell.regs_mut().pc = 0x40_1234;
    w.cell.regs_mut().gpr[19] = 0x1919;
    w.cell.regs_mut().fp.0[5] = 55;
    w.services.cpu_fp = Some(77); // the caller's FP state is in the CPU
    let (ptid, ctid) = (DATA + 0x100, DATA + 0x104);
    // AArch64: clone(flags, stack, parent_tid, tls, child_tid)
    let (tid, out) = w.call(
        CLONE,
        &[
            PTHREAD_FLAGS | CLONE_CHILD_SETTID,
            0x60_0000,
            ptid,
            0x7777,
            ctid,
        ],
    );
    assert_eq!(
        (tid, out),
        (6, Outcome::Resume),
        "the caller gets the new id"
    );
    assert_eq!(w.cell.threads.len(), 2);
    assert_eq!(w.peek(ptid, 4), 6u32.to_le_bytes(), "CLONE_PARENT_SETTID");
    assert_eq!(w.peek(ctid, 4), 6u32.to_le_bytes(), "CLONE_CHILD_SETTID");
    let child = w.thread(6).clone();
    assert_eq!(child.regs.gpr[0], 0, "the child sees 0");
    assert_eq!((child.regs.sp, child.regs.tls), (0x60_0000, 0x7777));
    assert_eq!((child.regs.pc, child.regs.gpr[19]), (0x40_1234, 0x1919));
    assert_eq!(
        (child.regs.fp.0[0], child.regs.fp.0[5]),
        (77, 55),
        "FP copied"
    );
    assert_eq!(child.clear_tid, ctid, "CLONE_CHILD_CLEARTID");
    assert_eq!(w.cell.regs().tls, 0, "the caller keeps its thread pointer");

    // x86_64: clone(flags, stack, parent_tid, child_tid, tls)
    let mut x = World::new(Arch::X86_64);
    assert_eq!(
        x.call(56, &[PTHREAD_FLAGS, 0x60_0000, ptid, ctid, 0x8888])
            .0,
        6
    );
    let child = x.thread(6).clone();
    assert_eq!((child.regs.tls, child.clear_tid), (0x8888, ctid));
}

#[test]
fn clones_that_are_not_threads_are_refused() {
    let mut w = World::new(Arch::Aarch64);
    const SIGCHLD: u64 = 17;
    // glibc's fork(): a new process.
    assert_eq!(
        w.call(CLONE, &[0x120_0000 | SIGCHLD, 0, 0, 0, 0]).0,
        -ENOSYS
    );
    assert_eq!(
        w.call(CLONE, &[0x100 | 0x800, 0, 0, 0, 0]).0,
        -ENOSYS,
        "no CLONE_THREAD"
    );
    assert_eq!(
        w.call(CLONE, &[PTHREAD_FLAGS | 0x2000_0000, 0, 0, 0, 0]).0,
        -EINVAL,
        "CLONE_NEWUTS"
    );
    // A kernel-half or non-canonical thread pointer would fault in the
    // kernel when loaded into the FS base.
    for tls in [0xffff_8000_0000_0000, 0x0000_8000_0000_0000, u64::MAX] {
        assert_eq!(
            w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, tls, 0]).0,
            -EPERM,
            "tls {tls:#x}"
        );
    }
    assert_eq!(w.cell.threads.len(), 1);
    assert_eq!(w.services.log, "", "refusals are not missing calls");
    w.services.room = Some(100);
    assert_eq!(
        w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, 0, 0]).0,
        -EAGAIN_,
        "no room"
    );
    assert_eq!(w.cell.threads.len(), 1);
}

#[test]
fn clone3_reads_its_argument_block() {
    let mut w = World::new(Arch::Aarch64);
    let args = |flags: u64, stack: u64, size: u64, tls: u64, set_tid: u64| {
        // flags, pidfd, child_tid, parent_tid, exit_signal, stack,
        // stack_size, tls, set_tid (glibc fills pidfd without CLONE_PIDFD)
        [
            flags,
            DATA + 0x200,
            DATA + 0x200,
            DATA + 0x204,
            0,
            stack,
            size,
            tls,
            set_tid,
        ]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect::<Vec<u8>>()
    };
    w.poke(DATA, &args(PTHREAD_FLAGS, 0x50_0000, 0x1_0000, 0x99, 0));
    assert_eq!(w.call(CLONE3, &[DATA, 64]).0, 6);
    let child = w.thread(6).clone();
    assert_eq!(child.regs.sp, 0x51_0000, "stack plus its size");
    assert_eq!((child.regs.tls, child.clear_tid), (0x99, DATA + 0x200));
    assert_eq!(w.peek(DATA + 0x204, 4), 6u32.to_le_bytes(), "parent_tid");

    assert_eq!(
        w.call(CLONE3, &[DATA, 63]).0,
        -EINVAL,
        "smaller than version 0"
    );
    assert_eq!(w.call(CLONE3, &[0xdead_0000, 64]).0, -EFAULT);
    w.poke(DATA, &args(PTHREAD_FLAGS, 0x50_0000, 0x1_0000, 0, 1));
    assert_eq!(
        w.call(CLONE3, &[DATA, 72]).0,
        -EINVAL,
        "set_tid is not supported"
    );
    assert_eq!(
        w.call(CLONE3, &[DATA, 64]).0,
        7,
        "ignored beyond the size given"
    );
    w.poke(DATA, &args(PTHREAD_FLAGS | 17, 0, 0, 0, 0));
    assert_eq!(
        w.call(CLONE3, &[DATA, 64]).0,
        -EINVAL,
        "a signal in the flags"
    );
    w.poke(DATA, &args(0x100_0000, 0, 0, 0, 0));
    assert_eq!(w.call(CLONE3, &[DATA, 64]).0, -ENOSYS, "a process");
    assert_eq!(w.cell.threads.len(), 3);
}

#[test]
fn identifiers_per_thread() {
    let mut w = World::new(Arch::Aarch64);
    assert_eq!(
        w.call(GETTID, &[]).0,
        5,
        "the first thread is the cell's id"
    );
    assert_eq!(w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, 0, 0]).0, 6);
    w.switch_to(6);
    assert_eq!(w.call(GETTID, &[]).0, 6);
    assert_eq!(w.call(GETPID, &[]).0, 5, "one process id for all threads");
    assert_eq!(w.call(SET_TID_ADDRESS, &[DATA + 8]).0, 6);
    assert_eq!(w.thread(6).clear_tid, DATA + 8);
    assert_eq!(w.thread(5).clear_tid, 0, "per thread");
}

#[test]
fn thread_exit_clears_its_tid_and_wakes_the_joiner() {
    let mut w = World::new(Arch::Aarch64);
    let tid_word = DATA + 0x40;
    w.poke(tid_word, &6u32.to_le_bytes());
    assert_eq!(w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, 0, tid_word]).0, 6);
    // pthread_join: wait while the word holds the thread's id.
    assert_eq!(
        w.call(
            FUTEX,
            &[
                tid_word,
                FUTEX_WAIT_BITSET | CLOCK_REALTIME,
                6,
                0,
                0,
                u32::MAX as u64
            ]
        )
        .1,
        Outcome::Block
    );
    assert!(w.cell.threads.next(0));
    assert_eq!(w.cell.threads.current().tid, 6);
    assert_eq!(w.call(EXIT, &[9]).1, Outcome::Block, "only the thread ends");
    assert_eq!(w.cell.threads.len(), 1);
    assert_eq!(w.peek(tid_word, 4), [0; 4], "the tid word is cleared");
    assert!(w.cell.threads.next(0), "the joiner was woken");
    assert_eq!(w.cell.regs().gpr[0], 0, "its wait returns 0");
    assert_eq!(w.call(EXIT, &[4]).1, Outcome::Exit(4), "the last thread");
    assert_eq!(w.cell.exit_status, Some(4));

    let mut w = World::new(Arch::Aarch64);
    w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, 0, 0]);
    assert_eq!(w.call(EXIT_GROUP, &[2]).1, Outcome::Exit(2), "every thread");
}

#[test]
fn a_pipe_write_wakes_the_threads_of_the_cell_waiting_on_descriptors() {
    const PIPE2: u64 = 59;
    const READ: u64 = 63;
    let mut w = World::new(Arch::Aarch64);
    let fds = DATA + 0x200;
    assert_eq!(w.call(PIPE2, &[fds, 0]).0, 0);
    let fd = |at: u64| u64::from(u32::from_le_bytes(w.peek(at, 4).try_into().unwrap()));
    let (r, wr) = (fd(fds), fd(fds + 4));
    let main = w.cell.threads.current().tid;
    assert_eq!(w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, 0, 0]).0, 6);
    w.switch_to(6);
    assert_eq!(w.call(READ, &[r, DATA, 1]).1, Outcome::Block);
    // The world made it runnable again: it waits, as the kernel keeps it.
    w.cell.threads.current_mut().wait = Wait::Io { until: None };
    w.switch_to(main);
    w.poke(DATA + 0x300, b"x");
    assert_eq!(w.call(WRITE, &[1, DATA + 0x300, 1]).0, 1);
    assert!(!w.thread(6).wait.is_ready(), "the console is no pipe");
    assert_eq!(w.call(WRITE, &[wr, DATA + 0x300, 1]).0, 1);
    assert_eq!(w.thread(6).wait, Wait::Again, "it reads again");
}

#[test]
fn futex_waits_block_and_wakes_wake() {
    let mut w = World::new(Arch::Aarch64);
    let word = DATA + 0x80;
    w.poke(word, &1u32.to_le_bytes());
    assert_eq!(w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, 0, 0]).0, 6);
    assert_eq!(
        w.call(FUTEX, &[word, FUTEX_WAIT | PRIVATE, 0, 0]).0,
        -EAGAIN_,
        "changed"
    );
    assert_eq!(
        w.call(FUTEX, &[word, FUTEX_WAIT | PRIVATE, 1, 0]).1,
        Outcome::Block
    );
    assert_eq!(
        w.cell.threads.current().wait,
        Wait::Futex {
            addr: word,
            bitset: u32::MAX,
            until: None
        }
    );
    assert!(w.cell.threads.next(0));
    assert_eq!(w.cell.threads.current().tid, 6);
    assert_eq!(
        w.call(FUTEX, &[word + 4, FUTEX_WAKE, 1]).0,
        0,
        "another word"
    );
    assert_eq!(w.call(FUTEX, &[word, FUTEX_WAKE | PRIVATE, 1]).0, 1);
    assert_eq!(w.thread(5).wait, Wait::Ready);
    assert_eq!(w.thread(5).regs.gpr[0], 0, "the wait returns 0");
    assert_eq!(w.call(FUTEX, &[word, FUTEX_WAKE, 1]).0, 0, "nobody left");

    // Bitsets: only intersecting waiters wake.
    let mut w = World::new(Arch::Aarch64);
    w.poke(word, &0u32.to_le_bytes());
    for _ in 0..2 {
        w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, 0, 0]);
    }
    for (tid, bits) in [(6, 1), (7, 2)] {
        w.switch_to(tid);
        assert_eq!(
            w.call(FUTEX, &[word, FUTEX_WAIT_BITSET, 0, 0, 0, bits]).1,
            Outcome::Block
        );
    }
    w.switch_to(5);
    assert_eq!(
        w.call(FUTEX, &[word, FUTEX_WAKE_BITSET, i32::MAX as u64, 0, 0, 2])
            .0,
        1
    );
    assert_eq!(w.thread(7).wait, Wait::Ready);
    assert!(!w.thread(6).wait.is_ready());
    assert_eq!(
        w.call(FUTEX, &[word, FUTEX_WAKE, 0]).0,
        1,
        "asked for none, wakes one"
    );
}

#[test]
fn futex_timeouts_and_errors() {
    let mut w = World::new(Arch::Aarch64);
    w.services.clock = 1_000;
    let word = DATA + 0x80;
    let ts = DATA + 0x90;
    w.poke(word, &3u32.to_le_bytes());
    w.poke(
        ts,
        &[0i64.to_le_bytes(), 20_000_000i64.to_le_bytes()].concat(),
    );
    // FUTEX_WAIT: relative.
    assert_eq!(w.call(FUTEX, &[word, FUTEX_WAIT, 3, ts]).1, Outcome::Block);
    let until = |w: &World| match w.cell.threads.current().wait {
        Wait::Futex { until, .. } => until,
        _ => None,
    };
    assert_eq!(until(&w), Some(20_001_000));
    assert!(!w.cell.threads.next(20_000_999), "not yet");
    assert!(w.cell.threads.next(20_001_000));
    assert_eq!(w.cell.regs().gpr[0] as i64, -ETIMEDOUT_);
    // FUTEX_WAIT_BITSET: absolute, monotonic or real time.
    w.poke(ts, &[1i64.to_le_bytes(), 0i64.to_le_bytes()].concat());
    w.call(FUTEX, &[word, FUTEX_WAIT_BITSET, 3, ts, 0, 1]);
    assert_eq!(until(&w), Some(1_000_000_000));
    w.cell.threads.current_mut().wait = Wait::Ready;
    let real = 1_700_000_000_000_000_000i64 + 1_000 + 7; // 7 ns from now
    w.poke(
        ts,
        &[
            (real / 1_000_000_000).to_le_bytes(),
            (real % 1_000_000_000).to_le_bytes(),
        ]
        .concat(),
    );
    w.call(
        FUTEX,
        &[word, FUTEX_WAIT_BITSET | CLOCK_REALTIME, 3, ts, 0, 1],
    );
    assert_eq!(until(&w), Some(1_007));
    w.cell.threads.current_mut().wait = Wait::Ready;
    w.poke(ts, &[0i64.to_le_bytes(), 999i64.to_le_bytes()].concat());
    assert_eq!(
        w.call(FUTEX, &[word, FUTEX_WAIT_BITSET, 3, ts, 0, 1]).0,
        -ETIMEDOUT_,
        "a deadline already passed"
    );
    assert_eq!(
        w.call(FUTEX, &[word, FUTEX_WAIT_BITSET, 4, ts, 0, 1]).0,
        -EAGAIN_,
        "value first"
    );

    for (args, err, what) in [
        ([word + 2, FUTEX_WAIT, 3, 0, 0, 0], -EINVAL, "misaligned"),
        (
            [word + 2, FUTEX_WAKE, 1, 0, 0, 0],
            -EINVAL,
            "misaligned wake",
        ),
        (
            [word, FUTEX_WAIT_BITSET, 3, 0, 0, 0],
            -EINVAL,
            "empty bitset",
        ),
        (
            [word, FUTEX_WAKE_BITSET, 1, 0, 0, 0],
            -EINVAL,
            "empty wake bitset",
        ),
        (
            [0xdead_0000, FUTEX_WAIT, 3, 0, 0, 0],
            -EFAULT,
            "unmapped word",
        ),
        (
            [word, FUTEX_WAIT, 3, 0xdead_0000, 0, 0],
            -EFAULT,
            "unmapped timeout",
        ),
        (
            [word, FUTEX_WAIT | CLOCK_REALTIME, 3, 0, 0, 0],
            -ENOSYS,
            "real time on WAIT",
        ),
        ([word, 5, 1, 0, 0, 0], -ENOSYS, "FUTEX_WAKE_OP"),
    ] {
        assert_eq!(w.call(FUTEX, &args).0, err, "{what}");
    }
    w.poke(
        ts,
        &[0i64.to_le_bytes(), 1_000_000_000i64.to_le_bytes()].concat(),
    );
    assert_eq!(
        w.call(FUTEX, &[word, FUTEX_WAIT, 3, ts]).0,
        -EINVAL,
        "bad timeout"
    );
    assert_eq!(w.cell.threads.current().wait, Wait::Ready, "never blocked");
}

/// Each row of design D4 of `complete-blocking-calls`.
#[test]
fn a_requeue_wakes_some_waiters_and_moves_others() {
    let (first, second) = (DATA + 0x80, DATA + 0x84);
    let at = |w: &mut World, tid| match w.thread(tid).wait {
        Wait::Futex { addr, .. } => addr,
        _ => 0,
    };
    // Threads 6 to 9 wait on the first word, 9 with a bitset and a deadline.
    let four = || {
        let mut w = World::new(Arch::Aarch64);
        w.poke(first, &3u32.to_le_bytes());
        w.poke(DATA, &[1u64.to_le_bytes(), 0u64.to_le_bytes()].concat());
        for _ in 0..4 {
            w.call(CLONE, &[PTHREAD_FLAGS, 0, 0, 0, 0]);
        }
        for tid in 6..=9 {
            w.switch_to(tid);
            let last = [first, FUTEX_WAIT_BITSET, 3, DATA, 0, 2];
            let args = if tid == 9 {
                last
            } else {
                [first, 0, 3, 0, 0, 0]
            };
            assert_eq!(w.call(FUTEX, &args).1, Outcome::Block);
        }
        w.switch_to(5);
        w
    };
    let mut w = four();
    let all = i32::MAX as u64;
    let requeue = [first, FUTEX_REQUEUE | PRIVATE, 1, 2, second, 0];
    assert_eq!(w.call(FUTEX, &requeue).0, 3, "one woken, two moved");
    assert_eq!(w.thread(6).regs.gpr[0], 0, "its wait returns 0");
    assert_eq!(
        [6, 7, 8, 9].map(|t| at(&mut w, t)),
        [0, second, second, first]
    );
    let requeue = [first, FUTEX_CMP_REQUEUE, 0, all, second, 3];
    assert_eq!(w.call(FUTEX, &requeue).0, 1, "0 wakes none");
    let moved = Wait::Futex {
        addr: second,
        bitset: 2,
        until: Some(1_000_000_000),
    };
    assert_eq!(w.thread(9).wait, moved, "its bitset and deadline stay");
    assert_eq!(w.call(FUTEX, &[first, FUTEX_WAKE, all]).0, 0);
    assert_eq!(w.call(FUTEX, &[second, FUTEX_WAKE, all]).0, 3);

    // A refused requeue changes nothing.
    let mut w = four();
    let unmapped = 0xdead_0000;
    let minus = -1i32 as u32 as u64;
    for (args, answer, what) in [
        (
            [first, FUTEX_CMP_REQUEUE, 1, 9, second, 4],
            -EAGAIN_,
            "word",
        ),
        (
            [unmapped, FUTEX_CMP_REQUEUE, 1, 9, second, 4],
            -EFAULT,
            "unmapped",
        ),
        (
            [unmapped, FUTEX_REQUEUE, 1, 9, second, 4],
            0,
            "reads no memory",
        ),
        (
            [first, FUTEX_REQUEUE, minus, 9, second, 0],
            -EINVAL,
            "wakes",
        ),
        (
            [first, FUTEX_REQUEUE, 1, minus, second, 0],
            -EINVAL,
            "moves",
        ),
        ([first + 2, FUTEX_REQUEUE, 1, 9, second, 0], -EINVAL, "from"),
        ([first, FUTEX_REQUEUE, 1, 9, second + 1, 0], -EINVAL, "to"),
        (
            [first, FUTEX_REQUEUE | CLOCK_REALTIME, 1, 9, second, 0],
            -ENOSYS,
            "real time",
        ),
    ] {
        assert_eq!(w.call(FUTEX, &args).0, answer, "{what}");
        assert_eq!([6, 7, 8, 9].map(|t| at(&mut w, t)), [first; 4], "{what}");
    }
}

#[test]
fn reserved_mappings_are_backed_by_mprotect() {
    let mut w = World::new(Arch::Aarch64);
    // A thread stack as glibc makes it: reserve, then open all but the
    // guard page at the bottom.
    let base = w.call(MMAP, &[0, 1 << 20, 0, 0x22]).0 as u64;
    assert_eq!(base, MMAP_BASE);
    assert!(
        w.pt().translate(&w.mem, base).is_none(),
        "reserved, not backed"
    );
    assert_eq!(w.call(MPROTECT, &[base + 4096, (1 << 20) - 4096, 3]).0, 0);
    assert!(
        w.pt().translate(&w.mem, base).is_none(),
        "the guard page stays"
    );
    let top = base + (1 << 20) - 8;
    assert_eq!(w.peek(top, 8), [0; 8]);
    w.poke(top, b"stacked!");
    assert_eq!(w.peek(top, 8), *b"stacked!");
    let t = w.pt().translate(&w.mem, base + 4096).unwrap();
    assert!(t.flags.is_writable() && !t.flags.is_executable());
    // Opening it again changes nothing; beyond the cursor is not reserved.
    assert_eq!(w.call(MPROTECT, &[base + 4096, 4096, 3]).0, 0);
    assert_eq!(w.call(MPROTECT, &[base + (1 << 20), 4096, 3]).0, -ENOMEM);

    // A large reservation opens with 2 MiB pages where it can.
    let big = w.call(MMAP, &[0, 8 << 20, 0, 0x22]).0 as u64;
    assert_eq!(w.call(MPROTECT, &[big + 4096, (8 << 20) - 4096, 3]).0, 0);
    let size = |w: &World, at: u64| w.pt().translate(&w.mem, at).unwrap().size;
    assert_eq!(size(&w, big + 4096), PageSize::Small);
    assert_eq!(size(&w, big + (2 << 20)), PageSize::Large);
    let before = w.frames.outstanding();
    assert_eq!(w.call(MUNMAP, &[big, 8 << 20]).0, 0);
    assert!(w.frames.outstanding() < before, "frames returned");
}

#[test]
fn time_returns_and_stores_epoch_seconds() {
    let mut w = World::new(Arch::X86_64);
    w.services.clock = 2_500_000_000;
    let expected = 1_700_000_002;
    assert_eq!(w.call(201, &[0]), (expected, Outcome::Resume));
    assert_eq!(w.call(201, &[DATA]), (expected, Outcome::Resume));
    assert_eq!(w.peek(DATA, 8), (expected as u64).to_le_bytes());
    assert_eq!(w.call(201, &[RO]).0, -EFAULT);
}

#[test]
fn time_does_not_exist_on_aarch64() {
    let mut w = World::new(Arch::Aarch64);
    // 201 is `listen` there: standard input is no socket.
    assert_eq!(
        w.call(201, &[0]).0,
        -errno::ENOTSOCK,
        "201 is not `time` on AArch64"
    );
}

/// Writable and executable anonymous memory (spec `linux-abi`, design D5 of
/// `node-jit`): a range without memory, whose pages a system call backs on
/// first touch, writing; `mprotect` turns reserved addresses into ranges
/// and mapped pages into write-or-execute pages; other protections,
/// `munmap` and `MAP_FIXED` take their part out; file mappings still refuse
/// both rights.
#[test]
fn wx_memory_comes_on_first_touch() {
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let before = w.frames.outstanding();
    // A JIT's code range: reserved, then made writable and executable.
    let code = w.call(MMAP, &[0, 512 << 20, 0, anon, u64::MAX, 0]).0 as u64;
    assert_eq!(w.call(226, &[code, 512 << 20, 7]).0, 0);
    assert_eq!(w.frames.outstanding(), before, "no memory yet");
    assert_eq!(w.pager.wx.ranges(), &[(code, code + (512 << 20))]);
    // A system call writing there gets a zeroed page, writing.
    w.pager.backing = true;
    let at = code + (100 << 20) + 8;
    assert_eq!(w.call(261, &[0, 3, 0, at]).0, 0, "prlimit64 into it");
    assert_eq!(w.peek(at, 8), (8u64 << 20).to_le_bytes());
    assert_eq!(w.peek(at - 8, 8), [0; 8]);
    let t = w.pt().translate(&w.mem, at).unwrap();
    assert_eq!((t.size, t.flags), (PageSize::Small, space::WX_WRITING));
    assert!(
        w.pt().translate(&w.mem, at + FRAME_SIZE).is_none(),
        "one page"
    );
    // And a read from a pipe (pieces copied by the pipe's own path).
    assert_eq!(w.call(59, &[DATA, 0]).0, 0, "pipe2");
    let fds = w.peek(DATA, 8);
    let (rd, wr) = (u64::from(fds[0]), u64::from(fds[4]));
    w.poke(DATA + 64, b"jit!");
    assert_eq!(w.call(64, &[wr, DATA + 64, 4]).0, 4);
    let piped = code + (150 << 20) + 100;
    assert_eq!(w.call(63, &[rd, piped, 4]).0, 4, "read into it");
    assert_eq!(w.peek(piped, 4), b"jit!");
    // Another protection takes its part out (and backs it, as reserved
    // addresses are); so does munmap.
    let ro = code + (200 << 20);
    assert_eq!(w.call(226, &[ro, FRAME_SIZE, 1]).0, 0);
    let t = w.pt().translate(&w.mem, ro).unwrap();
    assert!(!t.flags.is_writable() && !t.flags.contains(PageFlags::WRITE_OR_EXEC));
    assert_eq!(w.call(MUNMAP, &[code, 1 << 20]).0, 0);
    let end = code + (512 << 20);
    assert_eq!(
        w.pager.wx.ranges(),
        &[(code + (1 << 20), ro), (ro + FRAME_SIZE, end)]
    );
    // A mapped page made writable and executable keeps its frame.
    let frame = w.pt().translate(&w.mem, DATA).unwrap().phys;
    w.poke(DATA, b"code");
    assert_eq!(w.call(226, &[DATA, FRAME_SIZE, 7]).0, 0);
    let t = w.pt().translate(&w.mem, DATA).unwrap();
    assert_eq!((t.phys, t.flags), (frame, space::WX_WRITING));
    assert_eq!(w.peek(DATA, 4), b"code");
    // Both rights over a hole that is not reserved: refused, nothing changed.
    let ranges = w.pager.wx.clone();
    assert_eq!(w.call(226, &[0x7000_0000, FRAME_SIZE, 7]).0, -ENOMEM);
    assert_eq!(w.pager.wx, ranges);
    // MAP_FIXED over a range replaces it.
    let fixed = code + (300 << 20);
    let got = w.call(MMAP, &[fixed, FRAME_SIZE, 3, anon | MAP_FIXED, u64::MAX, 0]);
    assert_eq!(got.0 as u64, fixed);
    assert!(!w.pager.wx.contains(fixed) && w.pager.wx.contains(fixed + FRAME_SIZE));
    // Files: still never both.
    w.fs.put_file(b"/f", &[1; 4096]).unwrap();
    let read = rhizo_fs::OpenFlags {
        read: true,
        ..Default::default()
    };
    let fd = u64::from(w.fs.open(None, b"/f", read, 0).unwrap());
    assert_eq!(w.call(MMAP, &[0, 4096, 7, MAP_PRIVATE, fd, 0]).0, -EACCES);
    // Made so afterwards, its pages are still told to be of a file.
    let at = w.call(MMAP, &[0, 4096, 3, MAP_PRIVATE, fd, 0]).0 as u64;
    assert_eq!(w.call(MPROTECT, &[at, 4096, 7]).0, 0);
    let flags = w.pt().translate(&w.mem, at).unwrap().flags;
    assert!(flags.contains(PageFlags::WRITE_OR_EXEC) && w.pt().is_file(&w.mem, at));
}

/// At most 64 write-or-execute ranges (spec `linux-abi`): the call that
/// would need one more, a new range or a split, fails with `ENOMEM` and
/// changes nothing.
#[test]
fn wx_ranges_are_bounded() {
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let mut first = 0;
    for i in 0..space::MAX_WX_RANGES {
        let at = w.call(MMAP, &[0, 3 * FRAME_SIZE, 7, anon, u64::MAX, 0]).0 as u64;
        if i == 0 {
            first = at;
        }
        // A reserved gap keeps the next range apart.
        assert!(w.call(MMAP, &[0, FRAME_SIZE, 0, anon, u64::MAX, 0]).0 > 0);
    }
    let full = w.pager.wx.clone();
    assert_eq!(full.ranges().len(), space::MAX_WX_RANGES);
    let more = w.call(MMAP, &[0, FRAME_SIZE, 7, anon, u64::MAX, 0]).0;
    assert_eq!(more, -ENOMEM);
    let middle = first + FRAME_SIZE;
    assert_eq!(w.call(MUNMAP, &[middle, FRAME_SIZE]).0, -ENOMEM, "a split");
    assert_eq!(w.call(226, &[middle, FRAME_SIZE, 1]).0, -ENOMEM, "a split");
    assert_eq!(w.pager.wx, full);
    assert_eq!(w.call(MUNMAP, &[first, FRAME_SIZE]).0, 0, "a trim");
    assert_eq!(w.pager.wx.ranges().len(), space::MAX_WX_RANGES);
    assert_eq!(w.pager.wx.ranges()[0], (middle, first + 3 * FRAME_SIZE));
}

const MADVISE: u64 = 233;
const MADV_WIPEONFORK: u64 = 18;
const MADV_KEEPONFORK: u64 = 19;

/// Nothing is ever mapped below a cell's first address, and `madvise` says
/// so whatever the advice (change `add-bun-workload`); it still takes advice
/// on the addresses a cell may map.
#[test]
fn madvise_tells_that_the_lowest_pages_are_unmapped() {
    const MADV_NORMAL: u64 = 0;
    let mut w = World::new(Arch::Aarch64);
    for (at, len) in [(0, 4096), (0x3000, 4096), (0, USER_START + 4096)] {
        let r = w.call(MADVISE, &[at, len, MADV_NORMAL]).0;
        assert_eq!(r, -ENOMEM, "{at:#x}");
    }
    assert_eq!(w.call(MADVISE, &[USER_START, 4096, MADV_NORMAL]).0, 0);
    assert_eq!(w.call(MADVISE, &[0, 0, MADV_NORMAL]).0, 0, "no pages");
}

/// `MADV_DONTNEED` (spec `linux-abi`, change `add-bun-workload`): the pages
/// of the range read zero, with their permissions and frames, also in the
/// middle of 2 MiB pages, and those beside it keep their bytes.
#[test]
fn madvise_dontneed_gives_zeros() {
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let len = 4 << 20;
    let at = w.call(MMAP, &[0, len, 3, anon, u64::MAX, 0]).0 as u64;
    let end = at + len;
    let fill = |w: &mut World| {
        for page in (at..end).step_by(FRAME_SIZE as usize) {
            w.poke(page, b"full");
        }
    };
    fill(&mut w);
    let ro = at + 3 * FRAME_SIZE;
    assert_eq!(w.call(226, &[ro, FRAME_SIZE, 1]).0, 0);
    let (first, inner) = (at + FRAME_SIZE, len - 2 * FRAME_SIZE);
    let held = {
        // `mprotect` split its 2 MiB page: no more frames after that.
        assert_eq!(w.call(MADVISE, &[first, inner, MADV_DONTNEED]).0, 0);
        w.frames.outstanding()
    };
    for round in 0..2 {
        for page in (at..end).step_by(FRAME_SIZE as usize) {
            let full = page == at || page == end - FRAME_SIZE;
            let expected = if full { b"full" } else { &[0; 4] };
            assert_eq!(w.peek(page, 4), expected, "{page:#x}, round {round}");
            let flags = w.pt().translate(&w.mem, page).unwrap().flags;
            assert_eq!(flags.is_writable(), page != ro, "{page:#x}");
            if page != ro {
                w.poke(page, b"full");
            }
        }
        // Part of a page counts whole, as on Linux.
        let r = w.call(MADVISE, &[first, inner - 1, MADV_DONTNEED]).0;
        assert_eq!(r, 0);
        assert_eq!(w.frames.outstanding(), held, "no memory taken");
    }
}

/// The ranges `MADV_DONTNEED` refuses, and the addresses without a page it
/// passes over. A file's page keeps its bytes, copied on write or not.
#[test]
fn madvise_dontneed_refuses_files_and_skips_holes() {
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    w.fs.put_file(b"/f", &[b'F'; 8192]).unwrap();
    let read = rhizo_fs::OpenFlags {
        read: true,
        ..Default::default()
    };
    let fd = u64::from(w.fs.open(None, b"/f", read, 0).unwrap());
    let file = w.call(MMAP, &[0, 8192, 3, MAP_PRIVATE, fd, 0]).0 as u64;
    w.poke(file, b"mine");
    for page in [file, file + FRAME_SIZE] {
        let r = w.call(MADVISE, &[page, FRAME_SIZE, MADV_DONTNEED]).0;
        assert_eq!(r, -EINVAL);
    }
    assert_eq!(w.peek(file, 5), b"mineF");
    assert_eq!(w.peek(file + FRAME_SIZE, 2), b"FF");

    // A page, a gigabyte with nothing in it, a page.
    let hole = 1 << 30;
    let at = w.call(MMAP, &[0, hole, 0, anon, u64::MAX, 0]).0 as u64;
    let last = at + hole - FRAME_SIZE;
    for page in [at, last] {
        assert_eq!(w.call(226, &[page, FRAME_SIZE, 3]).0, 0);
        w.poke(page, b"full");
    }
    assert_eq!(w.call(MADVISE, &[at, hole, MADV_DONTNEED]).0, 0);
    assert_eq!((w.peek(at, 4), w.peek(last, 4)), (vec![0; 4], vec![0; 4]));
    assert!(w.pt().translate(&w.mem, at + FRAME_SIZE).is_none());

    // A write-or-execute page: zeros, and writing again.
    let code = w.call(MMAP, &[0, 8192, 3, anon, u64::MAX, 0]).0 as u64;
    w.poke(code, b"code");
    assert_eq!(w.call(226, &[code, 8192, 7]).0, 0);
    let run = w.pt().resolve_exec(&mut w.mem, &mut w.frames, code);
    assert_eq!(run, Ok(true));
    assert_eq!(w.call(MADVISE, &[code, 8192, MADV_DONTNEED]).0, 0);
    let t = w.pt().translate(&w.mem, code).unwrap();
    assert!(t.flags.contains(space::WX_WRITING) && !t.flags.is_executable());
    assert_eq!(w.peek(code, 4), [0; 4]);

    let refused = [
        (at + 8, FRAME_SIZE, -EINVAL),
        (at, u64::MAX - 8, -EINVAL),
        (0, FRAME_SIZE, -ENOMEM),
        (USER_END, FRAME_SIZE, -ENOMEM),
        (0xffff_8000_0000_0000, FRAME_SIZE, -ENOMEM),
        (at, 0, 0),
    ];
    for (addr, len, expected) in refused {
        let r = w.call(MADVISE, &[addr, len, MADV_DONTNEED]).0;
        assert_eq!(r, expected, "{addr:#x} {len:#x}");
    }
}

/// A page still in a lazily resumed cell's snapshot is brought in and zeroed,
/// or keeps its bytes where there is no memory for it. What was never there,
/// of a write-or-execute range too, stays out of memory.
#[test]
fn madvise_dontneed_of_a_page_still_to_restore() {
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let len = 4 * FRAME_SIZE;
    let at = w.call(MMAP, &[0, len, 7, anon, u64::MAX, 0]).0 as u64;
    let (page, frame) = (at + FRAME_SIZE, 5 << 30);
    w.pager.backing = true;
    w.pager.pending = Some((page, PageSize::Small, frame));
    w.pager.short = 1;
    w.mem.write_u64(frame, 7);
    assert_eq!(w.call(MADVISE, &[at, len, MADV_DONTNEED]).0, -ENOMEM);
    assert!(w.pager.pending.is_some());
    assert_eq!(w.call(MADVISE, &[at, len, MADV_DONTNEED]).0, 0);
    assert_eq!(w.mem.read_u64(frame), 0);
    for i in 0..4 {
        let there = w.translate(at + i * FRAME_SIZE).is_some();
        assert_eq!(there, i == 1, "page {i}");
    }
}

/// A fork's `MADV_DONTNEED` is the fork's alone (spec `linux-abi`), with 4 KiB
/// and 2 MiB pages; without memory for a page of its own it is refused, and
/// the fork still reads what was there.
#[test]
fn madvise_dontneed_leaves_a_fork_its_bytes() {
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let len = LARGE_PAGE_SIZE + FRAME_SIZE;
    let at = w.call(MMAP, &[0, len, 3, anon, u64::MAX, 0]).0 as u64;
    let pages = || (at..at + len).step_by(FRAME_SIZE as usize);
    pages().for_each(|page| w.poke(page, b"full"));
    let child = w.pt().fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let held = w.frames.outstanding();
    let limit = core::mem::replace(&mut w.frames.limit, held);
    let r = w.call(MADVISE, &[at, len, MADV_DONTNEED]).0;
    assert_eq!(r, -ENOMEM);
    assert!(pages().all(|page| w.peek(page, 4) == b"full"));
    w.frames.limit = limit;
    assert_eq!(w.call(MADVISE, &[at, len, MADV_DONTNEED]).0, 0);
    for page in pages() {
        assert_eq!(w.peek(page, 4), [0; 4], "{page:#x}");
        let mut other = [0; 4];
        memory::copy_from(&child, &w.mem, page, &mut other).unwrap();
        assert_eq!(&other, b"full", "the fork's {page:#x}");
        w.poke(page, b"mine");
    }
    space::destroy(child, &mut w.mem, &mut w.frames);
}

/// `MADV_WIPEONFORK` marks mapped memory and `MADV_KEEPONFORK` unmarks it
/// (design D22 of `add-cell-hierarchy`); `munmap` and `MAP_FIXED` take
/// their part out, `mprotect` keeps it. Addresses not mapped are refused
/// with `ENOMEM`, an unaligned start or part of a 2 MiB page with
/// `EINVAL`, and other advice changes nothing.
#[test]
fn wipeonfork_marks_and_keeponfork_unmarks() {
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let at = w.call(MMAP, &[0, 4 * FRAME_SIZE, 3, anon, u64::MAX, 0]).0 as u64;
    assert_eq!(w.call(MADVISE, &[at, 4 * FRAME_SIZE, 0]).0, 0, "NORMAL");
    assert_eq!(w.pager.wx.wiped(), &[]);
    assert_eq!(w.call(MADVISE, &[at, 100, MADV_WIPEONFORK]).0, 0);
    assert_eq!(w.pager.wx.wiped(), &[(at, at + FRAME_SIZE)], "whole pages");
    let end = at + 4 * FRAME_SIZE;
    assert_eq!(w.call(MADVISE, &[at, 4 * FRAME_SIZE, MADV_WIPEONFORK]).0, 0);
    assert_eq!(w.pager.wx.wiped(), &[(at, end)]);
    let second = at + FRAME_SIZE;
    assert_eq!(w.call(MADVISE, &[second, FRAME_SIZE, MADV_KEEPONFORK]).0, 0);
    assert_eq!(
        w.pager.wx.wiped(),
        &[(at, second), (second + FRAME_SIZE, end)]
    );
    assert_eq!(w.call(226, &[at, FRAME_SIZE, 1]).0, 0, "mprotect keeps it");
    assert_eq!(w.pager.wx.wiped()[0], (at, second));
    assert_eq!(w.call(MUNMAP, &[end - FRAME_SIZE, FRAME_SIZE]).0, 0);
    let fixed = at + 2 * FRAME_SIZE;
    let got = w.call(MMAP, &[fixed, FRAME_SIZE, 3, anon | MAP_FIXED, u64::MAX, 0]);
    assert_eq!(got.0 as u64, fixed);
    assert_eq!(w.pager.wx.wiped(), &[(at, second)]);
    assert!(w.pager.wx.ranges().is_empty());
    // Refused, nothing changed.
    let marks = w.pager.wx.clone();
    let wipe = MADV_WIPEONFORK;
    assert_eq!(w.call(MADVISE, &[end - FRAME_SIZE, 10, wipe]).0, -ENOMEM);
    assert_eq!(w.call(MADVISE, &[at + 8, 10, wipe]).0, -EINVAL);
    let big = w.call(MMAP, &[0, 2 << 20, 3, anon, u64::MAX, 0]).0 as u64;
    assert_eq!(w.call(MADVISE, &[big, FRAME_SIZE, wipe]).0, -EINVAL);
    assert_eq!(w.pager.wx, marks);
    assert_eq!(w.call(MADVISE, &[big, 2 << 20, wipe]).0, 0, "a whole page");
    assert_eq!(w.call(MADVISE, &[at, end - at, MADV_KEEPONFORK]).0, -ENOMEM);
    assert_eq!(w.call(MADVISE, &[at, second - at, MADV_KEEPONFORK]).0, 0);
    assert_eq!(w.pager.wx.wiped(), &[(big, big + (2 << 20))]);
}

/// A copy of a cell (here its fork) reads zero in its wipe ranges, with
/// each page's permissions, while the source keeps its contents and pages
/// outside the ranges stay shared (design D22 of `add-cell-hierarchy`).
#[test]
fn wipeonfork_pages_read_zero_in_a_copy() {
    let mut w = World::new(Arch::Aarch64);
    w.poke(DATA, &1u64.to_le_bytes());
    assert_eq!(w.call(MADVISE, &[DATA, FRAME_SIZE, MADV_WIPEONFORK]).0, 0);
    assert_eq!(w.call(MADVISE, &[RO, FRAME_SIZE, MADV_WIPEONFORK]).0, 0);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let kept = w.call(MMAP, &[0, FRAME_SIZE, 3, anon, u64::MAX, 0]).0 as u64;
    w.poke(kept, b"kept");
    let ro_before = w.pt().translate(&w.mem, RO).unwrap();
    let child = w.pt().fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let wiped = w.pager.wx.wiped().to_vec();
    let mut tlb = RecordingTlb::default();
    space::wipe(&child, &mut w.mem, &mut tlb, &mut w.frames, &wiped).unwrap();
    let read = |w: &World, pt: &PageTable<Aarch64>, at: u64| {
        let mut out = [0u8; 8];
        memory::copy_from(pt, &w.mem, at, &mut out).unwrap();
        out
    };
    assert_eq!(read(&w, &child, DATA), [0; 8], "wiped in the copy");
    assert_eq!(read(&w, &w.pt(), DATA), 1u64.to_le_bytes(), "the source's");
    let ro = child.translate(&w.mem, RO).unwrap();
    assert_ne!(ro.phys, ro_before.phys, "a frame of its own");
    assert!(!ro.flags.is_writable(), "still read only");
    let data = child.translate(&w.mem, DATA).unwrap();
    assert!(
        data.flags.is_writable() && data.flags.contains(PageFlags::NO_EXECUTE),
        "{:?}",
        data.flags
    );
    assert_eq!(&read(&w, &child, kept)[..4], b"kept", "shared as before");
    assert_eq!(
        child.translate(&w.mem, kept).unwrap().phys,
        w.pt().translate(&w.mem, kept).unwrap().phys
    );
}

/// Memory made inaccessible keeps its wipe marks, and one made accessible
/// again gets no 2 MiB page that a mark covers in part, though no table is
/// left there after a resume: a copy would lose the rest of the page, or
/// be refused (change `wiped-parts-stay-split`).
#[test]
fn no_large_page_is_backed_across_a_wipe_mark() {
    const MPROTECT: u64 = 226;
    const SIZE: u64 = 2 << 20;
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let at = w.call(MMAP, &[0, SIZE, 0, anon, u64::MAX, 0]).0 as u64;
    assert_eq!(at % SIZE, 0);
    let marked = at + 4 * FRAME_SIZE;
    // As a resume leaves it: the mark, and no table.
    w.pager.wx.wipe(marked, marked + FRAME_SIZE).unwrap();
    assert_eq!(w.call(MPROTECT, &[at, SIZE, 3]).0, 0);
    w.poke(marked, b"mine");
    w.poke(at, b"kept");
    let child = w.pt().fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    let wiped = w.pager.wx.wiped().to_vec();
    assert_eq!(wiped, [(marked, marked + FRAME_SIZE)]);
    let mut tlb = RecordingTlb::default();
    space::wipe(&child, &mut w.mem, &mut tlb, &mut w.frames, &wiped).expect("a copy");
    let read = |at: u64| {
        let mut out = [9u8; 4];
        memory::copy_from(&child, &w.mem, at, &mut out).unwrap();
        out
    };
    assert_eq!((read(at), read(marked)), (*b"kept", [0; 4]));
}

/// A cell reads its copy generation in `/run/rhizo/generation`, 8 bytes
/// little endian, as it is when opened; the file is read only (design D22
/// of `add-cell-hierarchy`).
#[test]
fn copy_generation_reads_in_run_rhizo() {
    const EROFS: i64 = 30;
    let mut w = World::new(Arch::Aarch64);
    let p = name(&mut w, "/run/rhizo/generation");
    let fd = w.call(OPENAT, &[AT_FDCWD, p, 0x8_0000 /* O_CLOEXEC */]).0;
    assert_eq!(fd, 3);
    assert_eq!(w.call(READ, &[3, DATA, 100]).0, 8);
    assert_eq!(w.peek(DATA, 8), 0u64.to_le_bytes());
    assert_eq!(w.call(READ, &[3, DATA, 100]).0, 0);
    w.cell.generation = 3;
    assert_eq!(w.call(LSEEK, &[3, 0, 0]).0, 0);
    assert_eq!(w.call(READ, &[3, DATA, 8]).0, 8);
    assert_eq!(w.peek(DATA, 8), 0u64.to_le_bytes(), "as when opened");
    assert_eq!(w.call(WRITE, &[3, DATA, 8]).0, -EBADF);
    assert_eq!(w.call(CLOSE, &[3]).0, 0);
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, 0]).0, 3);
    assert_eq!(w.call(READ, &[3, DATA, 8]).0, 8);
    assert_eq!(w.peek(DATA, 8), 3u64.to_le_bytes());
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, 1]).0, -EROFS);
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, 0x42]).0, -EROFS);
}

/// The lines of a `maps` text: each area's addresses, permissions and name.
fn areas(text: &[u8]) -> Vec<(u64, u64, String, String)> {
    let hex = |s: &str| u64::from_str_radix(s, 16).unwrap();
    let text = core::str::from_utf8(text).unwrap();
    (text.lines())
        .map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            assert_eq!(words[2..5], ["00000000", "00:00", "0"]);
            let (start, end) = words[0].split_once('-').unwrap();
            let name = words.get(5).copied().unwrap_or_default();
            (hex(start), hex(end), words[1].into(), name.into())
        })
        .collect()
}

/// A cell opens the file it was started from as `/proc/self/exe`, to read
/// (change `add-bun-workload`), whatever its own tree has at that path.
#[test]
fn proc_self_exe_is_the_program() {
    const ETXTBSY: i64 = 26;
    let mut w = World::new(Arch::Aarch64);
    w.fs.put_file(b"/proc/self/exe", b"PLANTED").unwrap();
    w.fs.put_file(b"/bin/prog", b"PROGRAM").unwrap();
    let p = name(&mut w, "/proc/self/exe");
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, 0]).0, -ENOENT, "none known");
    w.fs.set_program(b"/bin/prog");
    let fd = w.call(OPENAT, &[AT_FDCWD, p, 0x8_0000 /* O_CLOEXEC */]).0;
    assert_eq!(fd, 3);
    assert_eq!(w.fs.cloexec(3, None), Ok(true));
    assert_eq!(w.call(READ, &[3, DATA, 100]).0, 7);
    assert_eq!(w.peek(DATA, 7), b"PROGRAM");
    assert_eq!(w.call(WRITE, &[3, DATA, 7]).0, -EBADF);
    for flags in [1, 2, 0x200 /* O_TRUNC */] {
        assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, flags]).0, -ETXTBSY);
    }
    let own = name(&mut w, "/bin/prog");
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, own, 0x201]).0, -ETXTBSY);
}

/// `/proc/self/maps` holds the cell's areas as they are when it is opened,
/// in address order, and is read only (change `add-bun-workload`).
#[test]
fn proc_self_maps_tells_the_cells_areas() {
    const EACCES: i64 = 13;
    let mut w = World::new(Arch::Aarch64);
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    let p = name(&mut w, "/proc/self/maps");
    let code = w.call(MMAP, &[0, 3 * FRAME_SIZE, 7, anon, u64::MAX, 0]).0 as u64;
    let data = w.call(MMAP, &[0, 2 * FRAME_SIZE, 3, anon, u64::MAX, 0]).0 as u64;
    assert_eq!(w.call(226, &[data, FRAME_SIZE, 1]).0, 0, "mprotect");
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, 0]).0, 3);
    let read = |w: &mut World, fd| {
        let mut text = vec![0; 1 << 20];
        let n = w.fs.read(fd, &mut text, None).unwrap();
        areas(&text[..n])
    };
    assert_eq!(w.call(MUNMAP, &[data, 2 * FRAME_SIZE]).0, 0);
    let area = |start: u64, pages: u64, perms: &str, name: &str| {
        (start, start + pages * FRAME_SIZE, perms.into(), name.into())
    };
    let mut want = vec![
        area(DATA, 1, "rw-p", ""),
        area(RO, 1, "r--p", ""),
        area(code, 3, "rwxp", ""),
        area(data, 1, "r--p", ""),
        area(data + FRAME_SIZE, 1, "rw-p", ""),
        // Its pages are not in memory; the thread is on the last one.
        area(STACK_TOP - FRAME_SIZE, 1, "rw-p", "[stack]"),
    ];
    want.sort();
    assert_eq!(read(&mut w, 3), want, "as when opened");
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, 0]).0, 4);
    want.retain(|a| a.0 / FRAME_SIZE != data / FRAME_SIZE && a.0 != data + FRAME_SIZE);
    assert_eq!(read(&mut w, 4), want);
    for flags in [1, 2, 0x40, 0x200] {
        assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, flags]).0, -EACCES);
    }
    // Without memory for it, nothing is opened.
    w.services.room = Some(FRAME_SIZE);
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, 0]).0, -ENOMEM);
}

/// However many areas a cell makes, `maps` is bounded and ends with its
/// stack; what it takes counts against the cell's memory.
#[test]
fn proc_self_maps_is_bounded() {
    let mut w = World::new(Arch::Aarch64);
    w.frames.limit = 8192;
    let anon = MAP_ANONYMOUS | MAP_PRIVATE;
    for i in 0..3000 {
        let prot = 1 + 2 * (i % 2); // read only, then writable
        assert!(w.call(MMAP, &[0, FRAME_SIZE, prot, anon, u64::MAX, 0]).0 > 0);
    }
    let p = name(&mut w, "/proc/self/maps");
    let before = w.fs.charged();
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, 0]).0, 3);
    let held = w.fs.charged() - before;
    // The text and the slots of its blocks.
    let most = (64 << 10) + 16 * rhizo_fs::SLOT_COST;
    assert!((60 << 10..=most).contains(&held), "{held}");
    let mut text = vec![0; 1 << 20];
    let n = w.fs.read(3, &mut text, None).unwrap();
    let areas = areas(&text[..n]);
    assert!(areas.len() > 1000);
    assert_eq!(areas.last().unwrap().3, "[stack]");
    assert!(areas.windows(2).all(|a| a[0].1 <= a[1].0));
}

/// Nor is its walk longer in a cell of many pages: past 32 Ki of them the
/// areas are left out, and the stack is still there.
#[test]
fn proc_self_maps_looks_at_a_bounded_number_of_pages() {
    const LOOKED_AT: u64 = 32 << 10;
    let mut w = World::new(Arch::Aarch64);
    w.frames.limit = 1 << 20;
    // The same frame in every page: only the page tables count here.
    let (pt, first) = (w.pt(), MMAP_BASE);
    let frame = w.frames.alloc().unwrap();
    let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    for i in 0..LOOKED_AT + 5000 {
        let (at, tables) = (first + i * FRAME_SIZE, &mut || w.frames.alloc());
        pt.map(&mut w.mem, tables, at, frame, PageSize::Small, rw)
            .unwrap();
    }
    let p = name(&mut w, "/proc/self/maps");
    assert_eq!(w.call(OPENAT, &[AT_FDCWD, p, 0]).0, 3);
    let mut text = vec![0; 1 << 20];
    let n = w.fs.read(3, &mut text, None).unwrap();
    let areas = areas(&text[..n]);
    let one = areas.iter().find(|a| a.0 == first).expect("the pages");
    let pages = (one.1 - one.0) / FRAME_SIZE;
    // The rest were holes on the way to them.
    assert!((LOOKED_AT - 2048..=LOOKED_AT).contains(&pages), "{pages}");
    assert_eq!(areas.last().unwrap().3, "[stack]");
}

/// Spec `linux-abi`, "Fixed file modes": `umask` answers 022, the mask of
/// the modes files show, whatever mask it is given; changing a file's mode
/// succeeds on a file that exists and changes nothing (a file created
/// after asking for 077 and changed to 0600 still shows 0644).
#[test]
fn file_modes_stay_fixed() {
    for (arch, [umask, openat, fchmod, fchmodat]) in [
        (Arch::Aarch64, [166, 56, 52, 53]),
        (Arch::X86_64, [95, 257, 91, 268]),
    ] {
        let mut w = World::new(arch);
        assert_eq!(w.call(umask, &[0o077]).0, 0o022);
        assert_eq!(w.call(umask, &[0o022]).0, 0o022, "unchanged");
        let p = name(&mut w, "/x");
        assert_eq!(w.call(openat, &[AT_FDCWD, p, 0x41, 0o666]).0, 3);
        assert_eq!(w.call(fchmod, &[3, 0o600]).0, 0);
        assert_eq!(w.call(fchmod, &[9, 0o600]).0, -EBADF);
        assert_eq!(w.call(fchmodat, &[AT_FDCWD, p, 0o600, 0]).0, 0);
        let missing = name(&mut w, "/missing");
        assert_eq!(w.call(fchmodat, &[AT_FDCWD, missing, 0o600, 0]).0, -ENOENT);
        assert_eq!(
            w.call(fchmodat, &[AT_FDCWD, 0xdead_0000, 0o600, 0]).0,
            -EFAULT
        );
    }
    let mut w = World::new(Arch::X86_64);
    let p = name(&mut w, "/x");
    assert_eq!(w.call(2 /* open */, &[p, 0x41, 0o666]).0, 3);
    assert_eq!(w.call(90 /* chmod */, &[p, 0o600]).0, 0);
    assert_eq!(w.call(4 /* stat */, &[p, DATA]).0, 0);
    assert_eq!(w.peek(DATA + 24, 4), (0o100_644u32).to_le_bytes());
}

/// Holes count against the cell's memory like blocks (spec `isolation`,
/// "Bounded kernel memory per cell"): a write far past the end is refused
/// (`ENOSPC`) unless the cell has room for the file's block list.
#[test]
fn file_holes_are_metered() {
    let mut w = World::new(Arch::Aarch64);
    let p = name(&mut w, "/f");
    let fd = w.call(OPENAT, &[AT_FDCWD, p, 0x42]).0 as u64;
    let named = w.frames.kernel;
    w.poke(DATA, b"x");
    let far = rhizo_fs::DATA_MAX - 1;
    w.frames.kernel_limit = 64 << 10;
    let pwrite = 68;
    assert_eq!(w.call(pwrite, &[fd, DATA, 1, far]).0, -28, "ENOSPC");
    assert_eq!(w.frames.kernel, named, "a refusal counts nothing");
    w.frames.kernel_limit = 2 << 20;
    assert_eq!(w.call(pwrite, &[fd, DATA, 1, far]).0, 1);
    assert!(w.frames.kernel >= 512 << 10, "the block list is counted");
    assert_eq!(w.call(46 /* ftruncate */, &[fd, 0]).0, 0);
    assert_eq!(w.frames.kernel, named, "given back");
}

/// A cell that filled its memory with files lists their directory in one
/// call, removes them all and has its memory back; a directory larger than
/// the buffer needs memory for its place, and then gives every name.
#[test]
fn a_cell_with_no_memory_left_empties_a_directory() {
    let mut w = World::new(Arch::Aarch64);
    let d = name(&mut w, "/d");
    assert_eq!(w.call(34 /* mkdirat */, &[AT_FDCWD, d, 0]).0, 0);
    let dir = w.call(OPENAT, &[AT_FDCWD, d, 0]).0 as u64;
    let empty = w.frames.kernel;
    for i in 0..20 {
        let path = name(&mut w, &format!("/d/{i:04}"));
        let fd = w.call(OPENAT, &[AT_FDCWD, path, 0x42]).0;
        assert_eq!(w.call(CLOSE, &[fd as u64]).0, 0);
    }
    let full = w.frames.kernel;
    w.frames.kernel_limit = full;
    let part = |w: &mut World, len| w.call(61 /* getdents64 */, &[dir, DATA, len]).0;
    let names = |w: &World, len: i64| -> Vec<u8> {
        let entries = w.peek(DATA, len as usize);
        entries
            .chunks(24)
            .flat_map(|e| e[19..23].to_vec())
            .collect()
    };
    // Too small a buffer: it would stop among the names.
    assert_eq!(part(&mut w, 240), -ENOMEM);
    w.frames.kernel_limit = full + rhizo_fs::PLACE_MAX;
    let len = part(&mut w, 240);
    let mut read = names(&w, len);
    let len = part(&mut w, 480);
    read.extend(names(&w, len));
    let all: String = (0..20).map(|i| format!("{i:04}")).collect();
    assert_eq!(read[8..], *all.as_bytes(), "none was lost");
    assert_eq!(w.call(62 /* lseek */, &[dir, 0, 0]).0, 0);
    w.frames.kernel_limit = full;
    let len = part(&mut w, 1024);
    assert_eq!(names(&w, len)[8..], *all.as_bytes(), "in one call");
    for i in 0..20 {
        let path = name(&mut w, &format!("/d/{i:04}"));
        assert_eq!(w.call(35 /* unlinkat */, &[AT_FDCWD, path, 0]).0, 0);
    }
    assert_eq!(w.frames.kernel, empty, "its memory back");
    w.frames.kernel_limit = empty;
    assert_eq!(part(&mut w, 1024), 0, "the end");
}

/// A cell's place in a directory counts against its memory (spec
/// `isolation`, "Bounded kernel memory per cell") until it is moved or
/// closed; a part refused for memory is given whole once there is some.
#[test]
fn places_in_directories_are_metered() {
    let mut w = World::new(Arch::Aarch64);
    let root = name(&mut w, "/");
    let dir = w.call(OPENAT, &[AT_FDCWD, root, 0]).0 as u64;
    for path in ["/a", "/b", "/c"] {
        let path = name(&mut w, path);
        assert_eq!(w.call(34 /* mkdirat */, &[AT_FDCWD, path, 0]).0, 0);
    }
    let start = w.frames.kernel;
    let part = |w: &mut World, len| w.call(61 /* getdents64 */, &[dir, DATA, len]).0;
    assert_eq!(part(&mut w, 72), 72, "., .. and a");
    let held = w.frames.kernel;
    assert!((start + 1..=start + rhizo_fs::PLACE_MAX).contains(&held));
    w.frames.kernel_limit = held + rhizo_fs::PLACE_MAX - 1;
    assert_eq!(part(&mut w, 24), -ENOMEM);
    w.frames.kernel_limit += 1;
    assert_eq!(part(&mut w, 24), 24);
    assert_eq!(w.peek(DATA + 19, 2), b"b\0", "none was lost");
    assert_eq!(w.frames.kernel, held);
    assert_eq!(w.call(62 /* lseek */, &[dir, 0, 0]).0, 0);
    assert_eq!(w.frames.kernel, start);
    assert_eq!(part(&mut w, 512), 144, "and dev");
    assert_eq!(w.call(CLOSE, &[dir]).0, 0);
    assert_eq!(w.frames.kernel, start, "given back");
}

/// What an `epoll` instance watches counts against the cell's memory (spec
/// `isolation`, "Bounded kernel memory per cell"), until the entry, the
/// descriptor or the instance goes.
#[test]
fn epoll_interests_are_metered() {
    const ADD: u64 = 1;
    let mut w = World::new(Arch::Aarch64);
    let ctl = 21;
    let cost = rhizo_fs::INTEREST_COST;
    let ep = w.call(20 /* epoll_create1 */, &[0]).0 as u64;
    let a = w.call(19 /* eventfd2 */, &[0, 0]).0 as u64;
    let b = w.call(19, &[0, 0]).0 as u64;
    let empty = w.frames.kernel;
    w.poke(DATA, &[1; 16]);
    w.frames.kernel_limit = empty + 2 * cost;
    assert_eq!(w.call(ctl, &[ep, ADD, a, DATA]).0, 0);
    assert_eq!(w.call(ctl, &[ep, ADD, a, DATA]).0, -17, "EEXIST");
    assert_eq!(w.frames.kernel, empty + cost);
    assert_eq!(w.call(ctl, &[ep, ADD, b, DATA]).0, 0);
    assert_eq!(w.call(ctl, &[ep, ADD, 0, DATA]).0, -ENOMEM);
    assert_eq!(w.frames.kernel, empty + 2 * cost);
    assert_eq!(w.call(ctl, &[ep, 2 /* delete */, a, 0]).0, 0);
    assert_eq!(w.frames.kernel, empty + cost);
    assert_eq!(w.call(CLOSE, &[b]).0, 0);
    assert_eq!(w.frames.kernel, empty);
    assert_eq!(w.call(ctl, &[ep, ADD, a, DATA]).0, 0);
    assert_eq!(w.call(CLOSE, &[ep]).0, 0);
    assert_eq!(w.frames.kernel, empty, "everything given back");
}
