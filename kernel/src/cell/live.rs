//! A cell while it lives in a host ([`Live`]), and the pages a lazily
//! resumed cell has yet to bring in.

use super::*;

/// A live cell and what the kernel keeps for it.
///
/// The order of the fields is kept as written, because the time of a system
/// call depends on it: what nearly every call reads (`demand`, `fs`,
/// `frames`, `ready` and `deadlines`) follows the cell, together, and what it
/// seldom needs comes after. With `output` ahead of them the median call of
/// the server workload (`server.syscall_p50_ns`) took 15 to 34 % longer on
/// Xeon 6975P-C and 8573C. A new field goes after them unless every call
/// reads it.
#[derive(Debug)]
#[repr(C)]
pub(super) struct Live {
    pub(super) cell: Cell,
    /// Pages it gets on demand: still to restore, and of its
    /// write-or-execute ranges.
    pub(super) demand: OnDemand,
    /// Its files and open descriptors (spec `files`).
    pub(super) fs: CellFiles,
    /// Frames counted against its memory quota.
    pub(super) frames: Meter,
    /// Since when it can run, for the workloads' latencies ([`prof`]).
    pub(super) ready: Ready,
    /// Deadlines of its threads' calls waiting on descriptors, kept for
    /// when they make them again (design D3 of `add-sockets-and-poll`).
    pub(super) deadlines: Vec<(u32, u64)>,
    pub(super) output: Option<Captured>,
    /// Its tables while it is parked, and then `cell.root` is 0 (change
    /// `park-idle-cells`, module [`park`]).
    pub(super) parked: Option<rhizo_mm::cow::Parked>,
    pub(super) abi: Abi,
    /// Parked and refused its tables: when it tries for them again
    /// ([`park::next_try`]); 0 once it has them.
    pub(super) tries_at: super::park::TriesAt,
    /// It ends for want of memory.
    pub(super) short: Option<Short>,
    /// CPUs whose TLB holds nothing stale for this cell (bit `n` for CPU
    /// `n`): none for a cell new to its tag, which drops the tag's old
    /// translations on its first entry on each CPU, and only the CPU that
    /// flushed after the cell's translations shrank, where flushes are not
    /// broadcast (design D5 of `add-smp-scheduling`).
    pub(super) clean: u32,
    /// CPUs it ran on (bit `n` for CPU `n`).
    pub(super) cpus: u32,
    /// The thread chosen last while it ran on several CPUs: turns go on
    /// from there the next time (design D5 of `add-parallel-threads`).
    pub(super) last: u32,
    /// Most CPUs that ran its threads at the same time (design D5 of
    /// `add-parallel-threads`).
    pub(super) peak: u32,
    /// Address-space tag (ASID/PCID), 0 if none was free.
    pub(super) tag: u16,
    /// Its memory may be shared with another cell, copy-on-write: it was
    /// forked, or is a fork.
    pub(super) shares: bool,
    /// It left its domain with public pages it shares, which its tables alone
    /// map for it: its first memory limit is to count what it holds, though
    /// it needs no lock ([`shares`](Self::shares)) for them.
    pub(super) shares_public: bool,
    pub(super) echo: bool,
    /// Its generator: none until it first asks for random bytes, never in a
    /// snapshot, and never shared with a fork (design D2 of
    /// `add-crypto-random`).
    pub(super) random: Option<Generator>,
    /// A socket it waited on changed since its last system call, for the
    /// workloads' count of wake-ups that found nothing ([`prof`]).
    pub(super) io_woken: bool,
    /// [`Host::wake`] came while no thread waited with a deadline: the next
    /// wait with one ends at once.
    pub(super) host_wake: bool,
    /// The host waits for it to pause ([`Host::run_to_pause`]): a call
    /// that blocks ends its slice, even when a thread could go on at once.
    pub(super) hold: bool,
}

// Those fields take five cache lines, which begin where the cell ends. One
// that grows past them moves the others: time the server workload again on
// several kinds of machine before changing the number.
const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(Live, demand) % 64 == 0);
    assert!(offset_of!(Live, output) - offset_of!(Live, demand) <= 5 * 64);
};

/// Why a cell that ended for want of memory got none, for the host (change
/// `finite-default-limits`, design D6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Short {
    pub by: memory::Refused,
    /// In MiB, 65,535 for more: the memory counted for it, which leaves out
    /// what it inherited, what it copied of that, and its limit.
    pub held: u16,
    pub copied: u16,
    pub limit: u16,
}

impl Live {
    /// The deadline thread `tid`'s call keeps, if it waited with one.
    pub(super) fn take_deadline(&mut self, tid: u32) -> Option<u64> {
        let i = self.deadlines.iter().position(|&(t, _)| t == tid)?;
        Some(self.deadlines.swap_remove(i).1)
    }

    /// Ends its threads' sleeps and times out their timed waits, waits on
    /// descriptors included: their calls, made again, find their deadline
    /// passed (design D1 of `fast-node-template`). Those deadlines are kept
    /// here, not in the cell, so a template's are gone: each of its threads
    /// waiting on descriptors with one gets a passed one.
    pub(super) fn expire_timers(&mut self) {
        for kept in &mut self.deadlines {
            kept.1 = 0;
        }
        for t in self.cell.threads.iter() {
            if let Wait::Io { until: Some(_) } = t.wait
                && !self.deadlines.iter().any(|&(tid, _)| tid == t.tid)
            {
                self.deadlines.push((t.tid, 0));
            }
        }
        self.cell.threads.expire_timers();
    }
}

impl Keyed for Box<Live> {
    fn key(&self) -> u32 {
        self.cell.id
    }
}

/// The pages a live cell gets on demand: those of a lazy resume still only
/// in the snapshot, and those of its write-or-execute ranges (design D5 of
/// `node-jit`), together so the pager of system calls reaches both through
/// one pointer.
#[derive(Debug, Default)]
pub(super) struct OnDemand {
    pub(super) lazy: Option<Lazy>,
    pub(super) wx: WxRanges,
}

impl OnDemand {
    /// The size of the page holding `addr` that is still only in the
    /// snapshot, if one is: after a try to restore it, there was no memory,
    /// and nothing else may be mapped in its place. Asked only where
    /// something would be: the faults that restore or copy a page do not.
    #[cold]
    #[inline(never)]
    pub(super) fn owed(&self, addr: u64) -> Option<PageSize> {
        let lazy = self.lazy.as_ref()?;
        let i = lazy
            .snapshot
            .find(addr)
            .filter(|&i| lazy.pending[i] != DONE)?;
        Some(lazy.snapshot.page(i).size)
    }
}

/// A page of a [`Lazy`] restored or dropped.
const DONE: u8 = 0;
/// A page of a [`Lazy`] still only in the snapshot.
const PENDING: u8 = 1;
/// A page of a [`Lazy`] still only in the snapshot, in a run a tracked save
/// joined (design D1 of `smaller-diffs`): told apart where a pending page
/// is told from a done one, so a resume that joins nothing pays no test.
const JOINS: u8 = 2;
/// Set beside either of these in a page whose frames the cell's meter counts
/// ([`Lazy::needs`]): whether others share them may change later.
const COUNTED: u8 = 4;

/// The snapshot of a lazily resumed cell and which of its pages are still
/// only in the snapshot.
#[derive(Debug)]
pub(super) struct Lazy {
    snapshot: Snapshot,
    pending: Vec<u8>,
    pub(super) left: usize,
}

/// The frames a page of `size` counts for a cell, `member` of a family of
/// forks or not.
fn counts(size: PageSize, member: bool) -> u64 {
    match member {
        true => rhizo_cell::quota::count(size),
        false => size.bytes() / FRAME_SIZE,
    }
}

/// Counts the page tables that pages in the order of their addresses need,
/// but the root.
struct Tables([u64; 3]);

impl Default for Tables {
    fn default() -> Self {
        Self([u64::MAX; 3])
    }
}

impl Tables {
    /// How many `page` needs that none before it did: one of each level but
    /// the root, and none of the last for a 2 MiB page.
    #[inline(always)]
    fn of(&mut self, page: &Page<'_>) -> u64 {
        // Most pages are in the table of the one before.
        match page.virt >> 21 == self.0[0] {
            true => 0,
            false => self.more(page),
        }
    }

    fn more(&mut self, page: &Page<'_>) -> u64 {
        let first = usize::from(page.size != PageSize::Small);
        let mut more = 0;
        for (last, shift) in self.0.iter_mut().zip([21, 30, 39]).skip(first) {
            let table = page.virt >> shift;
            more += u64::from(*last != table);
            *last = table;
        }
        more
    }
}

/// The page tables a cell restored from `snapshot` takes, its root included.
pub(super) fn tables_of(snapshot: &Snapshot) -> u64 {
    let (mut tables, mut count) = (Tables::default(), 1);
    let within = |i: usize, end: u64| i < snapshot.pages() && snapshot.page(i).virt < end;
    let (mut i, pages) = (0, snapshot.pages());
    while i < pages {
        let page = snapshot.page(i);
        count += tables.of(&page);
        i += 1;
        // The others of the same last table, in at most nine looks.
        let end = (page.virt | (PageSize::Large.bytes() - 1)) + 1;
        if page.size == PageSize::Small && within(i, end) {
            for step in [256, 128, 64, 32, 16, 8, 4, 2, 1] {
                if within(i + step - 1, end) {
                    i += step;
                }
            }
        }
    }
    debug_assert_eq!(count, {
        let mut each = Tables::default();
        let pages = (0..pages).map(|i| each.of(&snapshot.page(i)));
        1 + pages.sum::<u64>()
    });
    count
}

/// The frames that `snapshot` alone holds, which a memory limit counts.
pub(super) fn own_pages(snapshot: &Snapshot) -> u64 {
    let own = |p: &Page<'_>| match p.data {
        Data::Frame(phys) => !is_kept(phys) && !KernelFrames.is_shared(phys, p.size),
        Data::Bytes(_) => false,
    };
    let pages = (0..snapshot.pages()).map(|i| snapshot.page(i));
    pages.filter(own).map(|p| counts(p.size, false)).sum()
}

/// Pages and tables looked at before others may take [`SHARING`].
const COUNTED_AT_ONCE: u32 = 512;

/// What a cell alone holds of its memory, at `root` or in `parked`; what it
/// shares with others becomes the host's (design D2 of
/// `count-inherited-memory`). No CPU runs the cell, so what it holds stays.
/// Its copies may write and end between two parts: that takes references
/// away and never adds one of theirs to what the cell alone holds.
pub(super) fn count_held(root: u64, parked: Option<&rhizo_mm::cow::Parked>, shares: bool) -> Own {
    let (mut own, mut seen) = (Own::default(), 0);
    let mut held = shares.then(|| SHARING.lock());
    let mut see = |f: &mut KernelFrames, phys, size, shared| {
        own.see(f, phys, size, shared);
        seen += 1;
        if seen == COUNTED_AT_ONCE && held.take().is_some() {
            // Long enough for a CPU that waits to see it free.
            (0..16).for_each(|_| core::hint::spin_loop());
            (held, seen) = (Some(SHARING.lock()), 0);
        }
    };
    match parked {
        Some(list) => list.for_each_held::<Format, _>(&DirectMap, &mut KernelFrames, &mut see),
        None => PageTable::<Format>::from_root(root).for_each_held(
            &DirectMap,
            &mut KernelFrames,
            &mut see,
        ),
    }
    own
}

impl Live {
    /// Whether its first limit, were it given now, waits for
    /// [`Host::count_first`].
    pub(super) fn counts_first(&self) -> bool {
        !self.frames.is_limited() && (self.shares || self.shares_public) && !self.frames.is_family()
    }
}

impl Host {
    /// Before the first limit of live cell `id` (design D2 of
    /// `count-inherited-memory`): what it shares with other cells becomes the
    /// host's, and it counts the rest. One that never shared counts right.
    /// It is out of the scheduler meanwhile, whose lock is free for the other
    /// CPUs, and goes back as it was, parked if it was.
    pub(super) fn count_first(&mut self, id: u32) {
        if self.with_live(id, |live| live.counts_first()) != Some(true) {
            return;
        }
        let Some((mut live, wake)) = self.take_to_end(id) else {
            return; // it ended meanwhile
        };
        live.shares_public = false; // the host's from now on
        let mut own = count_held(live.cell.root, live.parked.as_ref(), true);
        own.pages += park::tables(&live);
        live.frames.count_own(&own);
        match live.parked.is_some() {
            true => self.admit(|s| park::file_parked(s, live)),
            false => self.requeue(live, wake),
        }
    }
}

impl Lazy {
    pub(super) fn new(snapshot: Snapshot) -> Self {
        let pages = snapshot.pages();
        Self {
            snapshot,
            pending: alloc::vec![PENDING; pages],
            left: pages,
        }
    }

    /// The snapshot it restores from.
    pub(super) fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// The snapshot it restores from, to change where none of its pages
    /// is restored yet.
    pub(super) fn snapshot_mut(&mut self) -> &mut Snapshot {
        &mut self.snapshot
    }

    /// Lets the snapshot give its frames back ([`Snapshot::give_back`]),
    /// and marks the runs it may restore whole.
    pub(super) fn give_back(&mut self) {
        self.snapshot.give_back();
        for run in self.snapshot.joined_runs() {
            self.pending[run].fill(JOINS);
        }
    }

    /// The snapshot back, nothing restored.
    pub(super) fn into_snapshot(self) -> Snapshot {
        self.snapshot
    }

    /// Restores the page containing `addr` if it is still pending.
    #[inline]
    pub(super) fn page_in(&mut self, pt: &PageTable<Format>, meter: &Meter, addr: u64) -> bool {
        (self.snapshot.find(addr)).is_some_and(|i| self.restore_at(pt, meter, i))
    }

    /// Restores page `i` of the snapshot if it is still pending.
    #[inline]
    fn restore_at(&mut self, pt: &PageTable<Format>, meter: &Meter, i: usize) -> bool {
        match meter.is_limited() {
            false => {
                let mut frames = Metered::<_, true> {
                    frames: KernelFrames,
                    meter,
                };
                self.restore(pt, &mut frames, i)
            }
            true => self.restore_counted(pt, meter, i),
        }
    }

    /// [`restore_at`](Self::restore_at) for a cell with a memory limit, which
    /// counts the page already.
    #[cold]
    #[inline(never)]
    fn restore_counted(&mut self, pt: &PageTable<Format>, meter: &Meter, i: usize) -> bool {
        let mut done = false;
        if self.pending[i] & JOINS != 0 {
            let run = self.snapshot.joined(i).unwrap_or(i..i + 1);
            let there = run.map(|i| self.there(meter, i)).sum();
            done = meter.restoring(there, || {
                self.restore_joined(i, pt, &mut cell_frames(meter))
            });
        }
        if !done && self.pending[i] != DONE {
            let there = self.there(meter, i);
            done = meter.restoring(there, || self.restore(pt, &mut cell_frames(meter), i));
        }
        if self.left == 0 {
            meter.expect(0, 0);
        }
        done
    }

    /// Frames of page `i`, not restored yet, that `meter` expects and the
    /// snapshot holds. One others shared as it was counted, and no longer do,
    /// is expected from now on.
    fn there(&mut self, meter: &Meter, i: usize) -> u64 {
        let page = self.snapshot.page(i);
        let Data::Frame(phys) = page.data else {
            return 0;
        };
        let count = counts(page.size, self.snapshot.meter().is_some());
        if self.pending[i] & COUNTED == 0 {
            if is_kept(phys) || KernelFrames.is_shared(phys, page.size) {
                return 0;
            }
            self.pending[i] |= COUNTED;
            meter.expect_more(count);
        }
        count
    }

    fn restore(&mut self, pt: &PageTable<Format>, frames: &mut impl Frames, i: usize) -> bool {
        match self.pending[i] {
            DONE => return false,
            p if p & JOINS == 0 => {}
            _ => {
                if self.restore_joined(i, pt, frames) {
                    return true;
                }
            }
        }
        if self
            .snapshot
            .restore_page(i, pt, &mut DirectMap, frames)
            .is_err()
        {
            return false;
        }
        let page = self.snapshot.page(i);
        // A 2 MiB page may have come back as 4 KiB pages: each its own.
        let mut at = page.virt;
        while page.flags.is_executable()
            && at < page.virt + page.size.bytes()
            && let Some(t) = pt.translate(&DirectMap, at)
        {
            user::sync_code(DirectMap::virt(t.phys), t.size.bytes());
            at += t.size.bytes();
        }
        self.pending[i] = DONE;
        self.left -= 1;
        true
    }

    /// Restores the 2 MiB page a tracked save joined that page `i` is part
    /// of, whole, if none of it is restored or dropped yet (design D1 of
    /// `smaller-diffs`); returns whether it did. Otherwise its pages are
    /// restored one by one from now on.
    #[cold]
    #[inline(never)]
    fn restore_joined(
        &mut self,
        i: usize,
        pt: &PageTable<Format>,
        frames: &mut impl Frames,
    ) -> bool {
        let run = self.snapshot.joined(i).unwrap_or(i..i + 1);
        if self.pending[run.clone()].iter().all(|&p| p & JOINS != 0)
            && self
                .snapshot
                .restore_run(run.clone(), pt, &mut DirectMap, frames)
        {
            self.left -= run.len();
            self.pending[run].fill(DONE);
            return true;
        }
        for p in &mut self.pending[run] {
            if *p & JOINS != 0 {
                *p ^= JOINS | PENDING;
            }
        }
        false
    }

    /// Has `meter` count the frames the pages still pending take as they are
    /// restored: theirs, but for those others share, and their page tables.
    /// [`unmapped`](Self::unmapped) takes from it what it finds here.
    /// A cell of a family of forks counts those it shares as well.
    pub(super) fn count_in(&mut self, meter: &Meter) {
        let member = self.snapshot.meter().is_some();
        let (mut frames, mut there) = (0, 0);
        let mut tables = Tables::default();
        for i in 0..self.pending.len() {
            if self.pending[i] == DONE {
                continue;
            }
            let page = self.snapshot.page(i);
            let shared = match page.data {
                Data::Frame(phys) if is_kept(phys) => true,
                Data::Frame(_) if member => false,
                // Shared since before its first limit: the host's (design
                // D2 of `count-inherited-memory`).
                Data::Frame(phys) => {
                    let shared = KernelFrames.is_shared(phys, page.size);
                    if shared {
                        KernelFrames.keep(phys, page.size);
                    }
                    shared
                }
                Data::Bytes(_) => false,
            };
            self.pending[i] &= !COUNTED;
            if !shared {
                self.pending[i] |= COUNTED;
                frames += counts(page.size, member);
                if let Data::Frame(_) = page.data {
                    there += counts(page.size, member);
                }
            }
            frames += tables.of(&page);
        }
        meter.expect(frames, there);
    }

    /// The frames [`count_in`](Self::count_in) would count, for a cell of no
    /// family without a limit.
    pub(super) fn to_count(&self) -> u64 {
        let mut tables = Tables::default();
        let pending = (0..self.pending.len()).filter(|&i| self.pending[i] != DONE);
        let frames = pending.map(|i| {
            let page = self.snapshot.page(i);
            let own = match page.data {
                Data::Frame(phys) => !is_kept(phys) && !KernelFrames.is_shared(phys, page.size),
                Data::Bytes(_) => true,
            };
            u64::from(own) * counts(page.size, false) + tables.of(&page)
        });
        frames.sum()
    }

    /// Bytes of the pages still pending that need frames of their own (not
    /// those it shares).
    pub(super) fn pending_bytes(&self) -> u64 {
        (0..self.pending.len())
            .filter(|&i| self.pending[i] != DONE)
            .map(|i| self.snapshot.page(i))
            .filter(|p| matches!(p.data, Data::Bytes(_)))
            .map(|p| p.size.bytes())
            .sum()
    }

    /// Drops pending pages inside `addr..addr + len` (the cell unmapped
    /// them), which `meter` counts no longer. It looks only at those pages
    /// (design D5 of `bound-long-calls`), so a page table goes with them if
    /// it held no other page of the snapshot; one emptied by several calls
    /// stays counted until the last page is restored or dropped.
    pub(super) fn unmapped(&mut self, meter: &Meter, addr: u64, len: u64) {
        if !meter.is_limited() {
            return self.discard(addr, len);
        }
        let first = self.snapshot.first_from(addr);
        let member = self.snapshot.meter().is_some();
        let mut end = first;
        let (mut frames, mut there, mut whole) = (0, 0, true);
        while end < self.pending.len() {
            let page = self.snapshot.page(end);
            if page.virt + page.size.bytes() > addr + len {
                break;
            }
            if self.pending[end] & COUNTED != 0 {
                frames += counts(page.size, member);
                if let Data::Frame(_) = page.data {
                    there += counts(page.size, member);
                }
            }
            whole &= self.pending[end] != DONE;
            end += 1;
        }
        // Parts of a call end where a last table does.
        let table = |i: usize| self.snapshot.page(i).virt >> 21;
        if whole
            && first < end
            && self.snapshot.page(first).size == PageSize::Small
            && table(first) == table(end - 1)
            && (first == 0 || table(first - 1) != table(first))
            && (end == self.pending.len() || table(end) != table(first))
        {
            frames += 1;
        }
        // Their frames are the cell's to take again.
        for i in first..end {
            if self.pending[i] != DONE {
                self.snapshot.give_up(i);
            }
        }
        self.discard(addr, len);
        meter.expect_less(frames, there);
        if self.left == 0 {
            meter.expect(0, 0);
        }
    }

    /// Drops pending pages inside `addr..addr + len`.
    pub(super) fn discard(&mut self, addr: u64, len: u64) {
        for i in self.snapshot.first_from(addr)..self.pending.len() {
            let page = self.snapshot.page(i);
            if page.virt + page.size.bytes() > addr + len {
                break;
            }
            if self.pending[i] != DONE {
                self.pending[i] = DONE;
                self.left -= 1;
            }
        }
    }

    /// Lets go of the frames of the pages inside `addr..addr + len`, all
    /// [discarded](Self::discard).
    #[cold]
    pub(super) fn give_up(&mut self, addr: u64, len: u64) {
        let first = self.snapshot.first_from(addr);
        for i in first..self.snapshot.first_from(addr + len) {
            self.snapshot.give_up(i);
        }
    }

    /// Restores every page still pending; returns whether none is left.
    /// Short of frames, those it could not restore stay pending: dropped,
    /// they would read as zeros.
    pub(super) fn finish(&mut self, pt: &PageTable<Format>, meter: &Meter) -> bool {
        for i in 0..self.pending.len() {
            if self.pending[i] != DONE {
                self.restore_at(pt, meter, i);
            }
        }
        self.left == 0
    }
}
