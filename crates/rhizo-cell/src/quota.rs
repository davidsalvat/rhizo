//! Per-cell quotas (spec `isolation`, design of `add-cell-quotas`): what
//! the host lets one cell use, and the accounting that enforces memory and
//! CPU time. Quotas are plain data in the [`Cell`](crate::Cell), so forks,
//! templates and snapshots carry them.

use alloc::sync::Arc;
use core::cell::Cell as Counter;
use core::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use rhizo_hal::PhysicalMemory;
use rhizo_mm::cow::Frames;
use rhizo_mm::paging::{EntryFormat, PageSize, PageTable};
use rhizo_mm::{FRAME_SIZE, LARGE_PAGE_SIZE};

mod account;
mod room;
pub use account::Account;
pub use room::CopyRoom;

/// Most descriptors any cell may have open (`rhizo_fs::FD_MAX`).
pub const FILES_MAX: u32 = 1024;

/// Sockets a cell may hold unless the host sets another quota
/// (`rhizo_fs::SOCKETS_DEFAULT`, finding S21): with the server ends of its
/// own connections, which the kernel makes at `connect`, a cell holds at
/// most 512 of the kernel's 4096 sockets.
pub const SOCKETS_DEFAULT: u32 = 256;

/// What a cell may use. Hitting a limit fails the call that needed more
/// (`ENOMEM`, `EMFILE`, `ENFILE`), except CPU time, which ends the cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    /// Bytes of memory the cell's pages and page tables may take (counted
    /// in whole frames).
    pub memory: u64,
    /// CPU time in nanoseconds, its system calls included and across
    /// suspend and resume, counted while the cell has this quota (a quota
    /// set later counts from then).
    pub cpu_ns: u64,
    /// Open descriptors (at most [`FILES_MAX`]).
    pub files: u32,
    /// Sockets held (open socket descriptions).
    pub sockets: u32,
}

impl Quota {
    /// No limit beyond the kernel's own: all of memory down to its reserve,
    /// unbounded CPU time, [`FILES_MAX`] descriptors, any number of sockets.
    pub const NONE: Self = Self {
        memory: u64::MAX,
        cpu_ns: u64::MAX,
        files: FILES_MAX,
        sockets: u32::MAX,
    };

    /// The memory limit in frames.
    pub fn frames(&self) -> u64 {
        self.memory / FRAME_SIZE
    }

    /// The descriptor limit, never above [`FILES_MAX`].
    pub fn files(&self) -> u32 {
        self.files.min(FILES_MAX)
    }
}

impl Quota {
    /// What a new cell may use: [`NONE`](Self::NONE), but at most
    /// [`SOCKETS_DEFAULT`] sockets, so no cell holds a large share of the
    /// kernel's.
    pub const DEFAULT: Self = Self {
        sockets: SOCKETS_DEFAULT,
        ..Self::NONE
    };
}

impl Default for Quota {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// One cell's memory meter: the frames counted against it and its limit
/// in frames (its memory quota). It lives with the cell, so taking frames
/// for it costs one pointer to the meter. Kernel memory held for the cell
/// other than its frames (file data and names, thread and socket records,
/// socket queues: design D4 of `add-cell-hierarchy`) is counted in bytes
/// and takes whole frames of the count.
///
/// While a meter with a limit lives, the part of its limit it does not
/// use is set aside for it in the kernel's [`RESERVE`].
///
/// A meter of a *family* ([`family`](Self::family), and its forks) counts
/// every page and page table its cell maps, shared or not (design D1 and D2
/// of `count-inherited-memory`), but those kept for nobody.
#[derive(Debug)]
pub struct Meter {
    used: Counter<u64>,
    limit: Counter<u64>,
    /// Bytes of kernel memory counted besides frames (their whole frames
    /// are in `used`).
    heap: Counter<u64>,
    /// Frames the pages still in its snapshot take as they are restored,
    /// for a cell with a limit: counted from its resume on.
    ahead: Counter<u64>,
    /// Those of `ahead` that exist: the snapshot holds them, so nothing is
    /// set aside for them (design D6 of `count-inherited-memory`).
    there: Counter<u64>,
    /// Those of `there` the page being restored has, and
    /// [`RESTORING`](Self::RESTORING) while frames are taken for one.
    coming: Counter<u64>,
    /// What `used` may reach: the limit less `ahead`.
    cap: Counter<u64>,
    /// The limit less `there`: what it leaves above `used` is set aside.
    room: Counter<u64>,
    /// Frames, page tables included, a cell without a limit took to copy
    /// what it shares since the host last forked it (design D3 of
    /// `finite-default-limits`). A copy unmapped later still counts: nothing
    /// tells its frame from another.
    copied: Counter<u64>,
    /// Frames set aside beside the limit, which the cell itself may not
    /// take: what is left of its module budget.
    budget: Counter<u64>,
    /// Those of `budget` for channels of its modules that ended, which queues
    /// take as they fill.
    rooms: Counter<u64>,
    /// Of `heap`, the bytes counted for queues, which the kernel takes only
    /// as they fill ([`charge_queue`](Self::charge_queue)).
    queues: Counter<u64>,
    /// The pot of its family, or of its crew.
    pot: Option<Arc<Pot>>,
    /// The pot of the file data it shares with its copies, or its source.
    files: Option<Arc<FilePot>>,
}

/// Frames the cells of one family of forks count and have not taken: what
/// they need to make their own copies of what they share, set aside in
/// [`RESERVE`]. A page `n` of them count is there `n - 1` times, and a
/// 2 MiB page mapped whole once more, for the page table a split needs.
///
/// Below zero only within a step, or while a copy is made of a page whose
/// other holder goes meanwhile.
///
/// The meters of a crew share one that stays empty, with their account
/// (design D5 of `add-cell-processes`).
#[derive(Debug, Default)]
struct Pot(AtomicI64, Option<Account>);

/// Frames set aside in [`RESERVE`] for blocks of files that several cells of
/// a family of forks count (design D7 of `count-inherited-memory`): a block
/// `n` of them count is there `n - 1` times. Not exact, as a block nobody
/// counts looks the same, so it never goes below zero: once it is empty,
/// what others hold is not given back. What is left goes with the family.
///
/// Cells change it on several CPUs, with no lock between them: each lets go
/// of a block before it takes its frame here. A copy of a block takes its
/// frame first, and puts it back if it turns out that nobody else held the
/// block by then. While one does so (from bit 48), a pot that looks short
/// may not be: others wait for it, a few microseconds at most.
#[derive(Debug, Default)]
struct FilePot(AtomicU64);

impl FilePot {
    const COPYING: u64 = 1 << 48;

    /// Takes `blocks` out, or all there are; returns how many.
    fn take(&self, blocks: u64) -> u64 {
        loop {
            let was = self.0.load(Ordering::Acquire);
            let had = was % Self::COPYING;
            if had < blocks && was >= Self::COPYING {
                core::hint::spin_loop();
                continue;
            }
            let (taken, order) = (blocks.min(had), Ordering::AcqRel);
            let set = (self.0).compare_exchange(was, was - taken, order, Ordering::Relaxed);
            if set.is_ok() {
                return taken;
            }
        }
    }

    /// Takes one for a copy to be made, until [`end_copy`](Self::end_copy);
    /// if there is none, whether one may be put back.
    fn start_copy(&self) -> Result<(), bool> {
        let start =
            |was: u64| (!was.is_multiple_of(Self::COPYING)).then(|| was - 1 + Self::COPYING);
        let started = (self.0).fetch_update(Ordering::AcqRel, Ordering::Acquire, start);
        started.map(|_| ()).map_err(|was| was >= Self::COPYING)
    }

    fn end_copy(&self, made: bool) {
        let done = Self::COPYING - u64::from(!made);
        self.0.fetch_sub(done, Ordering::AcqRel);
    }
}

impl Drop for FilePot {
    fn drop(&mut self) {
        RESERVE.shift(*self.0.get_mut() % Self::COPYING, 0);
    }
}

/// Frames a 2 MiB page counts in a family: its own, and the page table a
/// split needs, so that a cell at its limit can always split one.
const LARGE_COUNT: u64 = LARGE_PAGE_SIZE / FRAME_SIZE + 1;

/// Frames a page of `size` counts in a family.
#[inline(always)]
pub const fn count(size: PageSize) -> u64 {
    match size {
        PageSize::Small => 1,
        _ => LARGE_COUNT,
    }
}

/// Memory set aside for the cells of reserved domains (design D4 of
/// `add-cell-hierarchy`): what the limits of every live [`Meter`] leave
/// unused, and what the kernel holds for suspended cells. The kernel's
/// caches and cells without a limit may not take it.
///
/// What limited cells count for their queues stays here for as long as they
/// have them: counted, but taken only as they fill, it would look free
/// meanwhile. It also says how much that is ([`Reserve::promised`]), because
/// a queue that filled is then both taken and here, which must not refuse a
/// limited cell its own frames.
pub static RESERVE: Reserve = Reserve::new();

/// The frames a meter with `used` and `limit` sets aside in the
/// [`Reserve`]: what its limit leaves, none without a limit.
#[inline(always)]
fn held(used: u64, limit: u64) -> u64 {
    if limit < Quota::NONE.frames() {
        limit.saturating_sub(used)
    } else {
        0
    }
}

/// What a cell alone holds of the pages and page tables it maps, of 4 KiB and
/// of 2 MiB.
#[derive(Debug, Default)]
pub struct Own {
    pub pages: u64,
    pub large: u64,
}

impl Own {
    /// Counts one of them ([`PageTable::for_each_held`]), or makes it the
    /// host's if another cell shares it.
    pub fn see(&mut self, frames: &mut impl Frames, phys: u64, size: PageSize, shared: bool) {
        if frames.is_kept(phys) {
            return;
        }
        match size {
            _ if shared => frames.keep(phys, size),
            PageSize::Small => self.pages += 1,
            _ => self.large += 1,
        }
    }
}

impl Meter {
    /// A meter with `used` frames counted and a limit of `limit` frames.
    pub fn new(used: u64, limit: u64) -> Self {
        let held = held(used, limit);
        if held != 0 {
            RESERVE.hold(held);
        }
        Self {
            used: Counter::new(used),
            limit: Counter::new(limit),
            heap: Counter::new(0),
            ahead: Counter::new(0),
            there: Counter::new(0),
            coming: Counter::new(0),
            cap: Counter::new(limit),
            room: Counter::new(limit),
            copied: Counter::new(0),
            budget: Counter::new(0),
            rooms: Counter::new(0),
            queues: Counter::new(0),
            pot: None,
            files: None,
        }
    }

    /// The meter of the first cell of a new family, which maps nothing yet,
    /// with a limit of `limit` frames.
    pub fn family(limit: u64) -> Self {
        let mut first = Self::new(0, limit);
        first.pot = Some(Arc::default());
        first
    }

    /// Makes this meter, with a limit and of a family with no other member,
    /// that of the lead of a crew: what it counts is its account's from now
    /// on, and what is set aside stays. `false`, changing nothing, if it is no
    /// such meter, or has pages to restore.
    pub fn start_crew(&mut self) -> bool {
        let (used, limit) = (self.used.get(), self.limit.get());
        let (heap, queues) = (self.heap.get(), self.queues.get());
        let apart = self.ahead.get() != 0 || self.files.is_some();
        let Some(pot) = self.pot.as_mut().and_then(Arc::get_mut) else {
            return false;
        };
        if apart || pot.1.is_some() {
            return false;
        }
        // A crew counts the page tables that split its 2 MiB pages as it
        // takes them: what is set aside for them is the limit's again.
        let used = used - *pot.0.get_mut() as u64;
        pot.1 = Account::new(used, limit, heap, queues);
        if pot.1.is_none() {
            return false;
        }
        *pot.0.get_mut() = 0;
        self.lead_to_account();
        true
    }

    /// The lead has no process left, and counts for itself again what its
    /// account did, as before [`start_crew`](Self::start_crew): `large` 2 MiB
    /// pages of the cell are not the host's, and each has the page table a
    /// split needs set aside. `false`, changing nothing, if a process is left.
    #[cold]
    #[inline(never)]
    pub fn end_crew(&mut self, large: u64) -> bool {
        let Some(pot) = self.pot.as_mut().and_then(Arc::get_mut) else {
            return false;
        };
        let Some(account) = pot.1.take() else {
            return false;
        };
        let (used, limit, heap, queues) = account.close();
        self.used.set(used);
        self.heap.set(heap);
        self.queues.set(queues);
        self.put_limit(limit);
        self.set_shared(used + large, large as i64);
        true
    }

    /// The meter of one more process of this one's crew, if it is of one.
    pub fn process(&self) -> Option<Self> {
        self.account()?;
        let mut process = Self::new(0, 0);
        process.pot.clone_from(&self.pot);
        process.lead_to_account();
        Some(process)
    }

    /// Counts nothing itself and has a limit of 0: whatever it is asked for
    /// is past it, and there the account is asked. Other cells pay nothing
    /// for it.
    fn lead_to_account(&self) {
        for count in [&self.used, &self.heap, &self.queues] {
            count.set(0);
        }
        self.put_limit(0);
    }

    /// The account of its crew. The meter counts nothing if there is one.
    #[inline]
    pub fn account(&self) -> Option<&Account> {
        self.pot.as_ref()?.1.as_ref()
    }

    /// [`account`](Self::account), looked for only where the meter itself has
    /// a limit of 0.
    #[inline(always)]
    fn in_crew(&self) -> Option<&Account> {
        match self.limit.get() {
            0 => self.account(),
            _ => None,
        }
    }

    /// Whether its cell has a limit, of its own or its crew's.
    #[inline(always)]
    pub fn is_limited(&self) -> bool {
        self.limit.get() < Quota::NONE.frames()
    }

    /// Frames its limit, or its crew's, leaves: they are set aside. In a crew
    /// another process may take them first.
    #[inline]
    pub fn left(&self) -> u64 {
        match self.limit.get().saturating_sub(self.used.get()) {
            0 => self.left_in_crew(),
            left => left,
        }
    }

    #[cold]
    #[inline(never)]
    fn left_in_crew(&self) -> u64 {
        self.account().map_or(0, |account| {
            let (used, limit) = account.frames();
            limit.saturating_sub(used)
        })
    }

    /// The meters of a crew hold no count: one set in them would pass the
    /// account by.
    #[inline(always)]
    fn counts_itself(&self, count: u64) {
        debug_assert!(count == 0 || self.account().is_none(), "of a crew");
    }

    /// Whether the meter is of a family.
    #[inline(always)]
    pub fn is_family(&self) -> bool {
        self.pot.is_some()
    }

    /// The family's pot, for checks: which it is, and the frames in it.
    pub fn pot(&self) -> Option<(usize, i64)> {
        let pot = self.pot.as_ref()?;
        let which = Arc::as_ptr(pot) as usize;
        Some((which, pot.0.load(Ordering::Relaxed)))
    }

    /// The meter of a copy of this cell, without a limit yet: it counts all
    /// its source maps but the root table, which the copy takes next. With
    /// it, how many frames the pot got for that, for the caller to add to
    /// the [`RESERVE`]: in one step with the copy's limit, which the host
    /// has made sure of (its own copy) or takes from the source's (a cell's
    /// copy of itself). `None` if this meter is not of a family.
    #[must_use]
    pub fn fork(&self) -> Option<(Self, i64)> {
        // A crew's counts none: nothing it took is another cell's to count.
        let shared = self.pages().checked_sub(1)?;
        self.member(shared).map(|m| (m, shared as i64))
    }

    /// Has `copy`, a [fork](Self::fork) of this meter, count the file blocks
    /// this one counts, of the `blocks` its cell has (design D7 of
    /// `count-inherited-memory`). Returns how many the pot got for them, for
    /// the caller to add to the [`RESERVE`] as [`fork`](Self::fork)'s.
    #[must_use]
    pub fn fork_files(&mut self, copy: &mut Self, blocks: u64) -> i64 {
        let count = blocks.min((self.heap.get() - self.queues.get()) / FRAME_SIZE);
        if count == 0 {
            return 0;
        }
        let pot = self.files.get_or_insert_default();
        pot.0.fetch_add(count, Ordering::Relaxed);
        copy.files = Some(pot.clone());
        copy.heap.set(count * FRAME_SIZE);
        copy.used.set(copy.used.get() + count);
        count as i64
    }

    /// Whether the cell counts file data that other cells may count too.
    #[inline(always)]
    pub fn shares_files(&self) -> bool {
        self.files.is_some()
    }

    /// The pot of that data, for checks: which it is, and the frames in it.
    pub fn file_pot(&self) -> Option<(usize, u64)> {
        let pot = self.files.as_ref()?;
        let frames = pot.0.load(Ordering::Relaxed) % FilePot::COPYING;
        Some((Arc::as_ptr(pot) as usize, frames))
    }

    /// Counts `blocks` of file data fewer, which the cell gave up and others
    /// still hold: as many as the pot has, and no more than it counts.
    pub fn gave_up_files(&self, blocks: u64) {
        let blocks = blocks.min(self.heap().div_ceil(FRAME_SIZE));
        let taken = self.files.as_ref().map_or(0, |pot| pot.take(blocks));
        // What the limit leaves first: no frame looks free in between.
        self.credit(taken * FRAME_SIZE);
        RESERVE.shift(taken, 0);
    }

    /// Takes the frame of the cell's own copy of a counted block, which
    /// others hold, out of the pot, for the kernel to take next and until
    /// [`end_file_copy`](Self::end_file_copy). If there is none, whether to
    /// look again: another cell may be about to put one back, or to let go of
    /// the block.
    pub fn start_file_copy(&self) -> Result<(), bool> {
        self.files.as_ref().ok_or(false)?.start_copy()?;
        RESERVE.shift(1, 0);
        Ok(())
    }

    /// That copy is made, or was not: others let go of the block before the
    /// cell did. Comes before anything else is taken out of the pot.
    pub fn end_file_copy(&self, made: bool) {
        if let Some(pot) = &self.files {
            RESERVE.shift(0, u64::from(!made));
            pot.end_copy(made);
        }
    }

    /// The cell goes on as `to`, whose files then are the cell's.
    pub fn hand_files(&mut self, to: &mut Self) {
        to.files = self.files.take();
    }

    /// The cell has copies of its own of what it shared with other cells, and
    /// `blocks` that a template holds: it goes on with what the pot has for
    /// those, and shares it with no cell.
    pub fn part_files(&mut self, blocks: u64) {
        if let Some(pot) = self.files.take() {
            let kept = pot.take(blocks);
            self.files = (kept > 0).then(|| Arc::new(FilePot(kept.into())));
        }
    }

    /// The cell's files are gone, and others hold `blocks` of them: what the pot
    /// had for those, for the caller to take from the [`RESERVE`] once the
    /// meter has [ended](Self::end).
    #[must_use]
    pub fn leave_files(&mut self, blocks: u64) -> u64 {
        self.files.take().map_or(0, |pot| pot.take(blocks))
    }

    /// A meter without a limit for `pages` of the pages this one counts,
    /// which a snapshot of its cell refers to (design D6 of
    /// `count-inherited-memory`). `None` if this one is not of a family, or is
    /// of a crew.
    #[must_use]
    pub fn refer(&self, pages: u64) -> Option<Self> {
        if self.account().is_some() {
            return None;
        }
        let snapshot = self.member(pages)?;
        RESERVE.add(pages as i64);
        Some(snapshot)
    }

    /// [`refer`](Self::refer), for a second snapshot, with the `aside` frames
    /// that the caller set aside for it.
    #[must_use]
    pub fn second(&self, pages: u64, aside: u64) -> Option<Self> {
        let second = self.member(pages)?;
        RESERVE.add(pages as i64 - aside as i64);
        Some(second)
    }

    /// The meters, without a limit, of two snapshots of a cell of no family
    /// that refer to the same frames, `large` of them 2 MiB pages: the first
    /// of a family, each counting `pages`. Out of the `aside` frames that the
    /// caller set aside for them.
    #[must_use]
    pub fn pair(pages: u64, large: u64, aside: u64) -> (Self, Self) {
        let pot = Arc::new(Pot(AtomicI64::new((pages + large) as i64), None));
        let one = || {
            let mut one = Self::new(pages, Quota::NONE.frames());
            one.pot = Some(pot.clone());
            one
        };
        RESERVE.add((pages + large) as i64 - aside as i64);
        (one(), one())
    }

    /// Splits the meter of a cell that is suspended, whose snapshot refers
    /// to `pages` of its pages: a meter for the snapshot, and one for what
    /// the cell maps until its tables are gone. This one keeps the limit, the
    /// kernel memory and the count of the snapshot's pages, of no family.
    /// `None`, changing nothing, if it is not of one.
    #[must_use]
    pub fn suspend(&mut self, pages: u64) -> Option<(Self, Self)> {
        let snapshot = self.refer(pages)?;
        let mut mapped = Self::new(self.pages(), Quota::NONE.frames());
        mapped.pot = self.pot.take();
        self.set_pages(pages);
        Some((snapshot, mapped))
    }

    /// Joins the family of `snapshot`, which the cell of this meter is
    /// restored from: it shares nothing yet.
    pub fn join(&mut self, snapshot: &Self) {
        self.pot.clone_from(&snapshot.pot);
    }

    /// Leaves the family: the cell has private copies of what it shared, and
    /// gave everything back through this meter. What is still counted is
    /// mapped by others.
    pub fn leave_family(&mut self) {
        let pages = self.pages();
        self.set_shared(self.used.get() - pages, -(pages as i64));
        self.pot = None;
    }

    /// Counts `pages` fewer: the cell restored from this snapshot has them
    /// from now on, and counts them. `tables` more in the pot, for those it
    /// maps as a 2 MiB page.
    pub fn hand_over(&self, pages: u64, tables: i64) {
        // A crew's meter counts none: `set_shared` looks for its account.
        self.set_shared(self.used.get().wrapping_sub(pages), tables);
    }

    /// A meter of this family without a limit that counts `pages` that this
    /// one counts too, and has put them in the pot.
    fn member(&self, pages: u64) -> Option<Self> {
        let pot = self.pot.as_ref()?;
        pot.0.fetch_add(pages as i64, Ordering::Relaxed);
        let mut member = Self::new(pages, Quota::NONE.frames());
        member.pot = Some(pot.clone());
        Some(member)
    }

    /// Makes the pages and page tables of `pt`, the memory of a cell that
    /// becomes a template, the host's (design D3 of
    /// `count-inherited-memory`): they count for nobody from now on, and
    /// the meter counts nothing and has no limit left. `false`, changing
    /// nothing, if another cell counts one of them too: the template then
    /// stays a member of its family.
    pub fn freeze<F: EntryFormat>(
        &self,
        pt: &PageTable<F>,
        mem: &impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> bool {
        let (mut large, mut counted_twice) = (0, false);
        if self.pot.is_some() {
            pt.for_each_held(mem, frames, &mut |frames, phys, size, shared| {
                if !frames.is_kept(phys) {
                    counted_twice |= shared;
                    large += u64::from(size != PageSize::Small);
                }
            });
        }
        if counted_twice {
            return false;
        }
        pt.for_each_held(mem, frames, &mut |frames, phys, size, _| {
            frames.keep(phys, size);
        });
        RESERVE.add(self.give_up(large));
        true
    }

    /// Makes this meter, of a cell that alone holds `own`, the first of a
    /// family (design D2 of `count-inherited-memory`): what the cell shares
    /// is the host's, and it counts the rest. A 2 MiB page counts one frame
    /// more from now on, which a limit may leave no room for.
    pub fn start_family(&mut self, own: &Own) {
        let &Own { pages, large } = own;
        self.pot = Some(Arc::new(Pot::default()));
        let heap = self.heap.get().div_ceil(FRAME_SIZE);
        self.set_shared(pages + large * LARGE_COUNT + heap, large as i64);
    }

    /// Before the first limit of a cell of no family (design D2 of
    /// `count-inherited-memory`): it counts `own`, as if it had never forked.
    pub fn count_own(&self, own: &Own) {
        self.set_pages(own.pages + own.large * (LARGE_COUNT - 1));
    }

    /// The host parked the cell, which has a limit, and freed `tables` page
    /// tables it is to take again: they are [expected](Self::expect).
    pub fn expect_tables(&self, tables: u64) {
        self.expect(self.ahead.get() + tables, self.there.get());
    }

    /// Ends the meter of a cell whose memory went back through it: its whole
    /// limit and module budget stay set aside. Returns those frames, for the
    /// caller to give back in the step in which its parent gets its limit
    /// back, so that nobody takes in between what is promised to the parent.
    /// The meter counts nothing and has no limit left.
    #[inline]
    #[must_use]
    pub fn end(&self) -> u64 {
        if let Some(account) = self.in_crew() {
            return self.end_in_crew(account);
        }
        let aside = held(0, self.limit.get()) + self.budget.get();
        // Outside a family it gave back what others shared with it too, and
        // may count less than its heap.
        match self.pot {
            None if aside == 0 => {}
            None => RESERVE.add(aside as i64 + self.give_up(0)),
            Some(_) => RESERVE.add(aside as i64 + self.leave()),
        }
        aside
    }

    /// The account ends with the last meter that leads to it: the lead's.
    #[cold]
    #[inline(never)]
    fn end_in_crew(&self, account: &Account) -> u64 {
        let last = self.pot.as_ref().is_some_and(|p| Arc::strong_count(p) == 1);
        let limit = if last { account.end() } else { 0 };
        limit + self.budget.replace(0)
    }

    /// Leaves the family with a count of zero and no limit left. What was
    /// still counted is mapped by others, or the frames would have come
    /// back. Returns the change of the [`RESERVE`] this makes.
    #[cold]
    #[inline(never)]
    fn leave(&self) -> i64 {
        self.give_up(self.pages())
    }

    /// Counts nothing and has no limit left, with `shared` frames less in
    /// the pot. Returns the change of the [`RESERVE`] this makes.
    fn give_up(&self, shared: u64) -> i64 {
        let mut less = self.held() + self.budget.get();
        let queued = Reserve::queued(self.queued(self.limit.get()) as i64);
        let queued = queued + Reserve::marked(self.rooms.get() as i64);
        self.budget.set(0);
        self.rooms.set(0);
        self.queues.set(0);
        if let Some(pot) = &self.pot {
            pot.0.fetch_sub(shared as i64, Ordering::Relaxed);
            less += shared;
        }
        self.used.set(0);
        self.heap.set(0);
        self.ahead.set(0);
        self.there.set(0);
        self.put_limit(0);
        -(less as i64) - queued
    }

    /// Frames of the count that are pages and page tables.
    fn pages(&self) -> u64 {
        self.used.get() - self.heap.get().div_ceil(FRAME_SIZE)
    }

    /// Sets the frames counted, `pot` of them more now in the pot of the
    /// family, in one change of the [`RESERVE`]. Out of the way of the
    /// cells of no family.
    ///
    /// The meters of a crew count none, so there `used` is only how the count
    /// changes. A pot would lose what is not free again of it: the rest goes
    /// back to the account.
    #[cold]
    #[inline(never)]
    fn set_shared(&self, used: u64, pot: i64) {
        let Some(own) = &self.pot else { return };
        if self.limit.get() == 0
            && let Some(account) = &own.1
        {
            return account.give_back(pot.wrapping_sub_unsigned(used) as u64);
        }
        own.0.fetch_add(pot, Ordering::Relaxed);
        let was = self.held();
        self.used.set(used);
        RESERVE.add(self.held() as i64 - was as i64 + pot);
    }

    /// Counts `count` frames fewer in a family, `freed` of them free again.
    /// While others hold the page, what the limit leaves grows by what the
    /// pot loses: most of what a copy gives back as it ends.
    #[inline(always)]
    fn gave_back(&self, count: u64, freed: u64) {
        let used = self.used.get();
        match &self.pot {
            // Not in a crew, whose cap is 0.
            Some(pot)
                if freed == 0
                    && used.wrapping_sub(1) < self.cap.get()
                    && self.limit.get() < Quota::NONE.frames() =>
            {
                pot.0.fetch_sub(count as i64, Ordering::Relaxed);
                self.used.set(used - count);
            }
            // A crew's meter counts none: `set_shared` looks for its account.
            _ => self.set_shared(used.wrapping_sub(count), freed as i64 - count as i64),
        }
    }

    /// Counts a frame that another holder counts too, and sets it aside once
    /// more, until either gives it back ([`hand_over`](Self::hand_over)).
    /// `false`, changing nothing, past the limit.
    pub fn count_again(&self) -> bool {
        let used = self.used.get() + 1;
        if used > self.limit.get() {
            // It stays set aside as the count takes it out of the limit.
            return self.in_crew().is_some_and(|account| account.take(1));
        }
        RESERVE.add(1);
        self.set_used(used);
        true
    }

    /// Frames counted: in a crew by its account, as whatever asks a meter
    /// what its cell has.
    #[inline]
    pub fn used(&self) -> u64 {
        self.in_crew().map_or(self.used.get(), |a| a.frames().0)
    }

    /// Sets the frames counted.
    #[inline]
    pub fn set_used(&self, used: u64) {
        self.counts_itself(used);
        // Without a limit (most cells), one comparison.
        if self.limit.get() < Quota::NONE.frames() {
            let was = self.held();
            self.used.set(used);
            return RESERVE.shift(was, self.held());
        }
        self.used.set(used);
    }

    /// The limit in frames.
    #[inline]
    pub fn limit(&self) -> u64 {
        self.in_crew().map_or(self.limit.get(), |a| a.frames().1)
    }

    /// Sets the limit in frames.
    #[inline]
    pub fn set_limit(&self, limit: u64) {
        if let Some(account) = self.in_crew() {
            account.set_limit(limit);
            return;
        }
        RESERVE.add(self.move_limit(limit));
    }

    /// Sets the limit in frames, and returns by how much what is set aside
    /// changes, for the caller to [add](Reserve::add) to the [`RESERVE`]:
    /// where frames go from one meter's limit to another's, one change for
    /// all of them, so no CPU sees them set aside twice, or free. A crew's
    /// goes no lower than what it uses.
    #[inline]
    #[must_use]
    pub fn move_limit(&self, limit: u64) -> i64 {
        if let Some(account) = self.in_crew() {
            let moved = account.move_limit(limit);
            // Past its limit, a crew may be given the same one again.
            let same = || account.frames().1 == limit;
            debug_assert!(moved.is_some() || same(), "a limit below what a crew uses");
            return moved.unwrap_or(0);
        }
        let was = self.held();
        let queued = self.queued(limit) as i64 - self.queued(self.limit.get()) as i64;
        if limit >= Quota::NONE.frames() {
            // Its pages are counted as they are restored.
            self.ahead.set(0);
            self.there.set(0);
        }
        self.put_limit(limit);
        self.held() as i64 - was as i64 + Reserve::queued(queued)
    }

    /// Lowers the limit by what it leaves, `most` frames at most, and returns
    /// by how many: they stay set aside, as another meter's.
    pub fn lend(&self, most: u64) -> u64 {
        if let Some(account) = self.in_crew() {
            return account.lend(most);
        }
        let lent = self.limit().saturating_sub(self.counted()).min(most);
        RESERVE.add(self.move_limit(self.limit() - lent) + lent as i64);
        lent
    }

    /// Frames set aside for the cell's modules.
    pub fn budget(&self) -> u64 {
        self.budget.get()
    }

    /// Sets aside `frames` for the cell's modules, beside its limit, `rooms`
    /// of them for channels of those that ended.
    /// Returns the change of the [`RESERVE`] this makes, for the caller to
    /// add as [`move_limit`](Self::move_limit)'s.
    #[must_use]
    pub fn move_budget(&self, frames: u64, rooms: u64) -> i64 {
        let was = (self.budget.get(), self.rooms.get());
        self.budget.set(frames);
        self.rooms.set(rooms);
        frames as i64 - was.0 as i64 + Reserve::marked(rooms as i64 - was.1 as i64)
    }

    /// The frames kept in the [`RESERVE`] for its queues, with a limit of
    /// `limit` frames.
    fn queued(&self, limit: u64) -> u64 {
        match limit < Quota::NONE.frames() {
            true => self.queues.get().div_ceil(FRAME_SIZE),
            false => 0,
        }
    }

    #[inline(always)]
    fn put_limit(&self, limit: u64) {
        self.limit.set(limit);
        self.cap.set(limit.saturating_sub(self.ahead.get()));
        self.room.set(limit.saturating_sub(self.there.get()));
    }

    /// The frames set aside for the cell's limit now: what it leaves, and at
    /// least those that pages not restored yet take anew, also past it.
    #[inline(always)]
    pub fn held(&self) -> u64 {
        match self.limit.get() < Quota::NONE.frames() {
            true => (self.room.get().saturating_sub(self.used.get())).max(self.anew()),
            false => 0,
        }
    }

    /// Frames [expected](Self::expect) that nobody holds yet.
    #[inline(always)]
    fn anew(&self) -> u64 {
        self.ahead.get().saturating_sub(self.there.get())
    }

    /// Frames counted, those of the pages not restored yet included.
    pub fn counted(&self) -> u64 {
        self.used() + self.ahead.get()
    }

    /// Frames counted that the cell's snapshot still holds for it.
    pub fn there(&self) -> u64 {
        self.there.get()
    }

    /// Frames a cell without a limit took to copy what it shares.
    #[inline]
    pub fn copied(&self) -> u64 {
        self.copied.get()
    }

    /// Sets the frames [copied](Self::copied).
    #[inline]
    pub fn set_copied(&self, frames: u64) {
        self.copied.set(frames);
    }

    /// What a cell of no family is credited for `counted` frames it gives
    /// back, of which `freed` had no other holder: all of them against a
    /// limit; without one only those, or a copy would trade what it shares
    /// for new memory (design D3 of `finite-default-limits`). Never more
    /// than its pages count: what it inherited was not counted for it, and
    /// kernel memory it still holds stays counted.
    #[inline(always)]
    fn back(&self, counted: u64, freed: u64) -> u64 {
        match self.limit.get() < Quota::NONE.frames() {
            true => counted.min(self.pages()),
            false => freed.min(self.pages()),
        }
    }

    /// The bit of `coming`, above any count, that says so.
    const RESTORING: u64 = 1 << 63;

    /// Whether frames are taken for a page that is being restored.
    #[inline(always)]
    fn is_restoring(&self) -> bool {
        self.coming.get() & Self::RESTORING != 0
    }

    /// Frames the snapshot holds of the page being restored.
    #[inline(always)]
    fn coming(&self) -> u64 {
        self.coming.get() & !Self::RESTORING
    }

    /// Whether the cell may take nothing more.
    #[inline]
    pub fn is_full(&self) -> bool {
        let left = |a: &Account| a.frames().0 < a.frames().1;
        self.used.get() >= self.cap.get() && !self.account().is_some_and(left)
    }

    /// Whether `count` frames more would go past its limit, or its crew's.
    #[inline]
    pub fn lacks(&self, count: u64) -> bool {
        let fits = |a: &Account| a.frames().0 + count <= a.frames().1;
        self.used.get() + count > self.cap.get() && !self.account().is_some_and(fits)
    }

    /// Counts `frames` for the pages not restored yet, whatever the limit:
    /// they are the cell's already. The snapshot holds `there` of them.
    pub fn expect(&self, frames: u64, there: u64) {
        self.counts_itself(frames);
        let was = self.held();
        self.ahead.set(frames);
        self.there.set(there);
        self.put_limit(self.limit.get());
        RESERVE.shift(was, self.held());
    }

    /// Counts `frames` fewer of those [expected](Self::expect), `there` of
    /// them free again: the cell gave up pages not restored yet.
    pub fn expect_less(&self, frames: u64, there: u64) {
        self.expect(
            self.ahead.get().saturating_sub(frames),
            self.there.get().saturating_sub(there),
        );
    }

    /// Expects `frames` more, which the snapshot holds: of pages nobody else
    /// shares any more.
    pub fn expect_more(&self, frames: u64) {
        self.expect(self.ahead.get() + frames, self.there.get() + frames);
    }

    /// Restores a page with `restore`, which takes its frames from those
    /// [expected](Self::expect), and the limit refuses none: the count stays
    /// as it is, or grows once none is expected. `there` of them the snapshot
    /// holds, for the cell to adopt.
    pub fn restoring<R>(&self, there: u64, restore: impl FnOnce() -> R) -> R {
        let (was, ahead) = (self.used.get(), self.ahead.get());
        self.coming.set(there | Self::RESTORING);
        let r = restore();
        self.coming.set(0);
        let taken = self.used.get().saturating_sub(was);
        let left = ahead.saturating_sub(taken);
        if left != self.ahead.get() {
            self.expect(left, self.there.get());
        }
        r
    }

    /// Counts the `count` frames of a page the cell has from its snapshot
    /// from now on, or no longer (`back`). What was
    /// [expected](Self::expect) of them stays out of what is set aside.
    fn take_over(&self, count: u64, back: bool) {
        let coming = self.coming();
        // All three move alike for a page the snapshot held: what is set
        // aside stays, and this runs for each page of a resume.
        let was = (count != coming).then(|| self.held());
        let (used, there, ahead) = (self.used.get(), self.there.get(), self.ahead.get());
        let (used, there, ahead) = match back {
            false => (
                used + count,
                there.saturating_sub(coming),
                ahead.saturating_sub(count),
            ),
            true => (used - count, there + coming, ahead + count),
        };
        self.used.set(used);
        self.there.set(there);
        self.ahead.set(ahead);
        self.put_limit(self.limit.get());
        if let Some(was) = was {
            RESERVE.shift(was, self.held());
        }
    }

    /// Bytes of kernel memory counted besides frames.
    pub fn heap(&self) -> u64 {
        self.in_crew().map_or(self.heap.get(), |a| a.bytes().0)
    }

    /// Counts `bytes` of kernel memory the cell holds already, whatever the
    /// limit: past it, the cell keeps them and takes nothing more.
    pub fn bring(&self, bytes: u64) {
        if let Some(account) = self.in_crew() {
            return account.bring(bytes);
        }
        let pages = self.pages();
        self.heap.set(self.heap.get().saturating_add(bytes));
        self.set_pages(pages);
    }

    /// Sets the frames counted that are pages and page tables.
    pub fn set_pages(&self, pages: u64) {
        self.set_used(pages + self.heap.get().div_ceil(FRAME_SIZE));
    }

    /// Of `pages` frames that are to replace those counted, and are taken
    /// before these go, how many the limit has set aside already; `None` if
    /// they do not fit it beside the other kernel memory. `tables` of them are
    /// for 2 MiB pages that no 2 MiB of memory is found for: the limit need
    /// not hold these, or a cell that filled it with such pages could never
    /// have others.
    pub fn room_for(&self, pages: u64, tables: u64) -> Option<u64> {
        let all = pages - tables + self.heap.get().div_ceil(FRAME_SIZE);
        (all <= self.cap.get()).then(|| pages.min(self.held()))
    }

    /// Counts `bytes` of kernel memory besides frames; `false`, counting
    /// nothing, when that would take the count past the limit.
    pub fn charge(&self, bytes: u64) -> bool {
        let heap = self.heap.get();
        let Some(more) = heap.checked_add(bytes) else {
            return false;
        };
        let frames = more.div_ceil(FRAME_SIZE) - heap.div_ceil(FRAME_SIZE);
        match self.used.get().checked_add(frames) {
            Some(used) if used <= self.cap.get() => {
                self.heap.set(more);
                self.set_used(used);
                true
            }
            _ => self.charge_in_crew(bytes),
        }
    }

    /// [`charge`](Self::charge) past what the meter itself may count.
    #[cold]
    #[inline(never)]
    fn charge_in_crew(&self, bytes: u64) -> bool {
        self.account().is_some_and(|a| a.charge(bytes))
    }

    /// [`charge`](Self::charge) of `bytes` for which `own` frames of what the
    /// limit leaves are [held](Reserve::with_own): those counted are no
    /// longer held so, in the same change of the [`RESERVE`]. Returns how many
    /// those are; `None`, counting nothing, past the limit.
    pub fn charge_own(&self, bytes: u64, own: u64) -> Option<u64> {
        let heap = self.heap.get();
        let more = heap.checked_add(bytes)?;
        let frames = more.div_ceil(FRAME_SIZE) - heap.div_ceil(FRAME_SIZE);
        let used = self.used.get().checked_add(frames)?;
        if used > self.cap.get() {
            return self.account()?.charge_own(bytes, own);
        }
        let was = self.held();
        self.heap.set(more);
        self.used.set(used);
        let less = was - self.held();
        let own = less.min(own);
        RESERVE.add(-Reserve::with_own(less, own));
        Some(own)
    }

    /// Bytes counted for its queues.
    pub fn queues(&self) -> u64 {
        self.in_crew().map_or(self.queues.get(), |a| a.bytes().1)
    }

    /// Counts `heap` bytes of kernel memory more, or fewer, and `queues` of
    /// them for queues, which take them only as they fill: those stay set
    /// aside if it has a limit. `false`, changing nothing, past the limit.
    /// One change of the [`RESERVE`], so no other CPU sees them free
    /// meanwhile, or set aside twice.
    #[cold]
    pub fn recount(&self, heap: i64, queues: i64) -> bool {
        if let Some(account) = self.account() {
            return account.recount(heap, queues);
        }
        let left = self.queues.get().saturating_add_signed(queues);
        let bytes = self.heap.get().saturating_add_signed(heap).max(left);
        let used = self.pages() + bytes.div_ceil(FRAME_SIZE);
        if used > self.used.get() && used > self.cap.get() {
            return false;
        }
        self.put_heap(bytes, queues);
        true
    }

    /// The change [`recount`](Self::recount) makes, whatever the limit.
    fn put_heap(&self, bytes: u64, queues: i64) {
        RESERVE.add(self.move_heap(bytes, queues));
    }

    /// Counts `bytes` more for queues, past the limit if need be: they were
    /// counted within the limit of a cell that ended, which goes back to this
    /// one. Returns the change of the [`RESERVE`] this makes, for the caller
    /// to add as [`move_limit`](Self::move_limit)'s.
    #[must_use]
    pub fn take_on(&self, bytes: u64) -> i64 {
        if let Some(account) = self.in_crew() {
            account.bring_queues(bytes, bytes);
            return 0;
        }
        self.move_heap(self.heap.get() + bytes, bytes as i64)
    }

    /// [`put_heap`](Self::put_heap), returning the change of the
    /// [`RESERVE`].
    fn move_heap(&self, bytes: u64, queues: i64) -> i64 {
        self.counts_itself(bytes);
        let limit = self.limit.get();
        let was = (self.held(), self.queued(limit));
        let used = self.pages() + bytes.div_ceil(FRAME_SIZE);
        self.heap.set(bytes);
        self.used.set(used);
        self.queues
            .set(self.queues.get().saturating_add_signed(queues));
        let queued = self.queued(limit) as i64 - was.1 as i64;
        self.held() as i64 - was.0 as i64 + Reserve::queued(queued)
    }

    /// [`charge`](Self::charge) of `bytes` for a queue.
    pub fn charge_queue(&self, bytes: u64) -> bool {
        self.recount(bytes as i64, bytes as i64)
    }

    /// Gives back what [`charge_queue`](Self::charge_queue) counted.
    pub fn credit_queue(&self, bytes: u64) {
        self.recount(-(bytes as i64), -(bytes as i64));
    }

    /// [`bring`](Self::bring) of `bytes`, of which `queues` are for queues.
    pub fn bring_queues(&self, bytes: u64, queues: u64) {
        if let Some(account) = self.in_crew() {
            return account.bring_queues(bytes, queues);
        }
        self.put_heap(self.heap.get().saturating_add(bytes), queues as i64);
    }

    /// Gives back `bytes` counted by [`charge`](Self::charge), never more
    /// than were (what a cell inherited was never counted for it), nor any
    /// of its queues'.
    pub fn credit(&self, bytes: u64) {
        let heap = self.heap.get();
        let Some(less) = heap.checked_sub(bytes) else {
            return self.credit_past(bytes);
        };
        self.credit_to(heap, less.max(self.queues.get().min(heap)));
    }

    /// [`credit`](Self::credit) of more than it counts itself: a crew's
    /// account may.
    #[cold]
    #[inline(never)]
    fn credit_past(&self, bytes: u64) {
        match self.account() {
            Some(account) => account.credit(bytes),
            None => {
                let heap = self.heap.get();
                self.credit_to(heap, self.queues.get().min(heap));
            }
        }
    }

    #[inline(always)]
    fn credit_to(&self, heap: u64, less: u64) {
        let frames = heap.div_ceil(FRAME_SIZE) - less.div_ceil(FRAME_SIZE);
        self.heap.set(less);
        self.set_used(self.used.get().saturating_sub(frames));
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        match self.pot {
            None if self.queues.get() == 0 && self.rooms.get() == 0 => {
                RESERVE.shift(self.held() + self.budget.get(), 0)
            }
            _ => RESERVE.add(self.leave()),
        }
    }
}

/// Frames set aside ([`RESERVE`]).
#[derive(Debug, Default)]
pub struct Reserve(AtomicU64);

impl Reserve {
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// Frames set aside. The pot of a family may be a frame or a 2 MiB
    /// page short for a moment.
    #[inline]
    pub fn frames(&self) -> u64 {
        Self::both(self.0.load(Ordering::Relaxed)).0.max(0) as u64
    }

    /// Those of [`frames`](Self::frames) that no filled queue may have taken
    /// already: a cell with a limit is refused none of its own for them.
    #[inline]
    pub fn promised(&self) -> u64 {
        let (frames, queued) = Self::both(self.0.load(Ordering::Relaxed));
        (frames - queued).max(0) as u64
    }

    /// The change to [`add`](Self::add) for `frames` more, or fewer, kept
    /// for queues. The two counts are one word, so no CPU sees one changed
    /// without the other.
    const fn queued(frames: i64) -> i64 {
        frames + Self::marked(frames)
    }

    /// The change for `frames` more, or fewer, of those already set aside to
    /// be for queues.
    const fn marked(frames: i64) -> i64 {
        frames << Self::QUEUED_AT
    }

    /// Where the frames kept for queues are counted: above 128 TiB of
    /// memory, and up to 1 TiB of queues.
    const QUEUED_AT: u32 = 36;

    /// The frames set aside, and how many of them are for queues.
    #[inline(always)]
    fn both(word: u64) -> (i64, i64) {
        const UP: u32 = u64::BITS - Reserve::QUEUED_AT;
        let frames = (word << UP) as i64 >> UP;
        (frames, (word as i64 - frames) >> Self::QUEUED_AT)
    }

    /// Sets `more` frames aside, or as many fewer if negative.
    pub fn add(&self, more: i64) {
        if more != 0 {
            self.0.fetch_add(more as u64, Ordering::Relaxed);
        }
    }

    /// Sets `frames` aside for a holder that is not a meter (a suspended
    /// cell's reservation), until [`release`](Self::release).
    pub fn hold(&self, frames: u64) {
        self.shift(0, frames);
    }

    /// The change to [`add`](Self::add) for a holder of `frames`, `own` of
    /// them set aside for a cell already: they are
    /// [promised](Self::promised) once. Taken off again, as it is or in
    /// parts, it gives them back.
    #[inline(always)]
    pub const fn with_own(frames: u64, own: u64) -> i64 {
        frames as i64 + Self::marked(own as i64)
    }

    /// The frames and those of a cell's own of a [`with_own`](Self::with_own).
    #[inline(always)]
    pub const fn held_and_own(held: i64) -> (u64, u64) {
        let frames = held & ((1 << Self::QUEUED_AT) - 1);
        (frames as u64, (held >> Self::QUEUED_AT) as u64)
    }

    /// Gives back `frames` set aside by [`hold`](Self::hold).
    pub fn release(&self, frames: u64) {
        self.shift(frames, 0);
    }

    /// What a holder set aside goes from `from` to `to` frames at once: no
    /// CPU sees less than the smaller of the two.
    #[inline(always)]
    pub fn shift(&self, from: u64, to: u64) {
        if to > from {
            self.0.fetch_add(to - from, Ordering::Relaxed);
        } else if from > to {
            self.0.fetch_sub(from - to, Ordering::Relaxed);
        }
    }
}

/// Frames taken for one cell, counted against its [`Meter`]: an allocation
/// that would take the count past the limit fails, as when memory runs
/// out. Every frame a cell with a limit gives back is credited, whoever took
/// it first, so it holds at most its quota plus what it inherited from its
/// parent or template (counted against them).
///
/// Without a limit only frames no one else holds are credited, and the cell
/// must leave memory free, but not for the pages
/// it had in its snapshot: with `BACK`, frames are for those (design D4 of
/// `finite-default-limits`).
#[derive(Debug)]
pub struct Metered<'a, A, const BACK: bool = false> {
    /// Where frames come from.
    pub frames: A,
    /// The cell's meter (shared by every `Metered` of the cell).
    pub meter: &'a Meter,
}

impl<A: Frames, const BACK: bool> Metered<'_, A, BACK> {
    /// Takes a page of `size` that counts `count` frames. A meter with a
    /// limit takes frames its limit set aside: the source serves them even
    /// from a reserve of its own (finding S30 in `docs/security.md`).
    #[inline(always)]
    fn take(&mut self, size: PageSize, count: u64) -> Option<u64> {
        let used = self.meter.used.get().checked_add(count)?;
        if used > self.meter.cap.get() {
            return self.take_expected(size, used);
        }
        let limit = self.meter.limit.get();
        let phys = match size {
            _ if limit < Quota::NONE.frames() => self.frames.alloc_set_aside(size, &RESERVE.0),
            _ if !BACK => self.frames.alloc_unlimited(size, used),
            PageSize::Small => self.frames.alloc(),
            _ => self.frames.alloc_large(),
        }?;
        self.meter.used.set(used);
        Some(phys)
    }

    /// [`take`](Self::take) past what the cell may take, up to `used`
    /// frames: only for a page being restored, out of what its limit set
    /// aside or, past it, as a cell without a limit.
    #[cold]
    #[inline(never)]
    fn take_expected(&mut self, size: PageSize, used: u64) -> Option<u64> {
        let meter = self.meter;
        if let Some(account) = meter.account() {
            if !account.take(used) {
                self.frames.over_limit();
                return None;
            }
            let phys = self.frames.alloc_set_aside(size, &RESERVE.0);
            if phys.is_none() {
                account.untake(used);
            }
            return phys;
        }
        if !meter.is_restoring() {
            self.frames.over_limit();
            return None;
        }
        let count = used - meter.used.get();
        if used <= meter.room.get() || count <= meter.anew() {
            let phys = self.frames.alloc_set_aside(size, &RESERVE.0)?;
            meter.used.set(used);
            meter.ahead.set(meter.ahead.get().saturating_sub(count));
            meter.put_limit(meter.limit.get());
            return Some(phys);
        }
        let phys = match size {
            PageSize::Small => self.frames.alloc(),
            _ => self.frames.alloc_large(),
        }?;
        meter.set_used(used);
        Some(phys)
    }

    /// Whether the meter is of a family, which counts the page at `phys`.
    #[inline(always)]
    fn counts(&self, phys: u64) -> bool {
        self.meter.pot.is_some() && !self.frames.is_kept(phys)
    }

    /// [`alloc_copy`](Frames::alloc_copy) of a page a family counts: the
    /// count stays, and the frames come out of the pot, whatever the limit.
    /// A crew counted the page once, and what takes its place is one more.
    #[cold]
    #[inline(never)]
    fn alloc_shared(&mut self, size: PageSize) -> Option<u64> {
        let pot = self.meter.pot.as_ref()?;
        if pot.1.is_some() {
            return self.alloc_in_crew(size);
        }
        let copy = self.frames.alloc_set_aside(size, &RESERVE.0)?;
        pot.0
            .fetch_sub((size.bytes() / FRAME_SIZE) as i64, Ordering::Relaxed);
        Some(copy)
    }

    /// [`alloc_table`](Frames::alloc_table) for a page nobody counts, where
    /// the meter itself has no two frames left.
    #[cold]
    #[inline(never)]
    fn table_in_crew(&mut self) -> Option<u64> {
        match self.meter.left_in_crew() {
            0 | 1 => None,
            _ => self.alloc(),
        }
    }

    #[cold]
    #[inline(never)]
    fn alloc_in_crew(&mut self, size: PageSize) -> Option<u64> {
        match size {
            PageSize::Small => self.alloc(),
            _ => self.alloc_large(),
        }
    }
}

impl<A: Frames, const BACK: bool> Frames for Metered<'_, A, BACK> {
    fn over_limit(&mut self) {
        self.frames.over_limit();
    }

    #[inline(always)]
    fn alloc(&mut self) -> Option<u64> {
        self.take(PageSize::Small, 1)
    }

    #[inline(always)]
    fn alloc_large(&mut self) -> Option<u64> {
        if self.meter.pot.is_none() {
            return self.take(PageSize::Large, LARGE_PAGE_SIZE / FRAME_SIZE);
        }
        if self.meter.account().is_some() {
            return self.take(PageSize::Large, LARGE_PAGE_SIZE / FRAME_SIZE);
        }
        // The page table's frame stays set aside, now for the pot: a new
        // promise only without a limit, made before the page is looked for,
        // which then leaves it free.
        let new = i64::from(self.meter.limit.get() >= Quota::NONE.frames());
        RESERVE.add(new);
        let Some(phys) = self.take(PageSize::Large, LARGE_COUNT) else {
            RESERVE.add(-new);
            return None;
        };
        if let Some(pot) = &self.meter.pot {
            pot.0.fetch_add(1, Ordering::Relaxed);
        }
        Some(phys)
    }

    #[inline(always)]
    fn alloc_copy(&mut self, of: u64, size: PageSize) -> Option<u64> {
        match size {
            _ if self.counts(of) => self.alloc_shared(size),
            PageSize::Small => self.alloc(),
            _ => self.alloc_large(),
        }
    }

    /// A family's 2 MiB page counts its table already ([`LARGE_COUNT`]),
    /// whose frame comes out of the pot. Any other cell's table counts as
    /// a frame of its own, but never its last one: a copy it needs next of
    /// a page nobody counts (a page of the page cache) is not refused for
    /// it. Without one, the page is not split.
    #[inline(always)]
    fn alloc_table(&mut self, page: u64) -> Option<u64> {
        if self.counts(page) {
            return self.alloc_shared(PageSize::Small);
        }
        let (used, limit) = (self.meter.used.get(), self.meter.limit.get());
        if limit < Quota::NONE.frames() && used + 2 > limit {
            return self.table_in_crew();
        }
        self.alloc()
    }

    /// In a family, frames that no one else holds any more go back to the
    /// pot: the copy was for nothing.
    #[inline(always)]
    fn free_copied(&mut self, phys: u64, size: PageSize) {
        if !self.counts(phys) {
            return self.free(phys, size);
        }
        let meter = self.meter;
        self.frames.release(phys, size, |freed| {
            meter.set_shared(meter.used.get(), freed.unwrap_or(0) as i64);
        });
    }

    fn undo_copy(&mut self, of: u64, copy: u64) {
        match self.counts(of) {
            false => self.free(copy, PageSize::Small),
            true => self.free_copied(copy, PageSize::Small),
        }
    }

    fn is_kept(&self, phys: u64) -> bool {
        self.frames.is_kept(phys)
    }

    /// A reference to a frame the kernel keeps (a page of its page cache)
    /// was never counted for the cell, so giving it back credits nothing:
    /// a cell mapping and unmapping such a page lowered its count every
    /// time, below what it held (finding S30 in `docs/security.md`).
    #[inline(always)]
    fn free(&mut self, phys: u64, size: PageSize) {
        let meter = self.meter;
        self.frames.release(phys, size, |freed| {
            let Some(freed) = freed else { return };
            let used = meter.used.get();
            if meter.pot.is_none() {
                let count = size.bytes() / FRAME_SIZE;
                return meter.set_used(used - meter.back(count, freed));
            }
            meter.gave_back(count(size), freed);
        });
    }

    fn free_run(&mut self, phys: u64, count: u64) {
        let meter = self.meter;
        self.frames.release_run(phys, count, |counted, freed| {
            let used = meter.used.get();
            match meter.pot {
                None => meter.set_used(used - meter.back(counted, freed)),
                Some(_) => meter.gave_back(counted, freed),
            }
        });
    }

    #[inline(always)]
    fn share(&mut self, phys: u64, size: PageSize) {
        self.frames.share(phys, size);
    }

    #[inline(always)]
    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        self.frames.is_shared(phys, size)
    }

    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        self.frames.is_shared_run(phys, count)
    }

    /// Not counted: the page's frames stay the same.
    fn split(&mut self, phys: u64) -> bool {
        self.frames.split(phys)
    }

    /// Another mapping of a page a family counts is one frame more to copy
    /// it to.
    #[inline(always)]
    fn try_share(&mut self, phys: u64, size: PageSize) -> bool {
        let shared = self.frames.try_share(phys, size);
        if shared && self.counts(phys) {
            let count = count(size);
            self.meter
                .set_shared(self.meter.used.get() + count, count as i64);
        }
        shared
    }

    /// In a family, a snapshot of its cell counted the page until now, and
    /// what it put in the pot for it stays there.
    #[inline(always)]
    fn adopt(&mut self, phys: u64, size: PageSize) -> bool {
        let count = match size {
            _ if !self.meter.is_family() && self.meter.limit.get() >= Quota::NONE.frames() => {
                size.bytes() / FRAME_SIZE
            }
            _ if self.frames.is_kept(phys) => return true,
            _ if !self.meter.is_family() => size.bytes() / FRAME_SIZE,
            _ => count(size),
        };
        let used = self.meter.used.get() + count;
        // One being restored is the cell's already, whatever the limit.
        let fits = used <= self.meter.cap.get() || self.meter.is_restoring();
        match fits {
            true if self.meter.coming() != 0 => self.meter.take_over(count, false),
            true => self.meter.set_used(used),
            false => {}
        }
        fits
    }

    fn unadopt(&mut self, phys: u64, size: PageSize) {
        if self.meter.coming() != 0 {
            let count = match self.meter.is_family() {
                _ if self.frames.is_kept(phys) => return,
                true => count(size),
                false => size.bytes() / FRAME_SIZE,
            };
            return self.meter.take_over(count, true);
        }
        if !self.meter.is_family() {
            self.frames.share(phys, size);
            self.free(phys, size);
        } else if self.counts(phys) {
            self.meter.set_used(self.meter.used.get() - count(size));
        }
    }

    fn metered(&self) -> Option<(u64, u64)> {
        Some((self.meter.counted(), self.meter.limit()))
    }

    fn charge(&mut self, bytes: u64) -> bool {
        self.meter.charge(bytes)
    }

    fn charge_own(&mut self, bytes: u64, own: u64) -> Option<u64> {
        self.meter.charge_own(bytes, own)
    }

    fn credit(&mut self, bytes: u64) {
        self.meter.credit(bytes);
    }

    fn recount(&mut self, bytes: i64, queues: i64) -> bool {
        self.meter.recount(bytes, queues)
    }

    fn shares_files(&self) -> bool {
        self.meter.shares_files()
    }

    fn gave_up_files(&mut self, blocks: u64) {
        self.meter.gave_up_files(blocks);
    }

    fn start_file_copy(&mut self) -> Result<(), bool> {
        self.meter.start_file_copy()
    }

    fn end_file_copy(&mut self, made: bool) {
        self.meter.end_file_copy(made);
    }

    fn copied(&mut self, frames: u64) -> u64 {
        let copied = self.meter.copied() + frames;
        self.meter.set_copied(copied);
        copied
    }
}

#[cfg(test)]
mod account_tests;

#[cfg(test)]
mod family_tests;

#[cfg(test)]
mod file_tests;

#[cfg(test)]
mod queue_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::CountingFrames;

    /// Held by the tests that make meters with a limit, before any of them:
    /// they share the [`RESERVE`], where each leaves nothing.
    pub(super) struct Serial(#[expect(dead_code)] std::sync::MutexGuard<'static, ()>);

    pub(super) fn serial() -> Serial {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        RESERVE.0.store(0, Ordering::Relaxed); // whatever a failed test left
        Serial(serial)
    }

    impl Drop for Serial {
        fn drop(&mut self) {
            let left = RESERVE.0.load(Ordering::Relaxed) as i64;
            assert!(left == 0 || std::thread::panicking(), "{left} set aside");
        }
    }

    /// Without a limit, giving back a page others hold credits nothing, one
    /// frame or a run of them, until the last holder's (design D3 of
    /// `finite-default-limits`).
    #[test]
    fn without_a_limit_shared_frames_credit_nothing() {
        let _serial = serial();
        let used = Meter::new(0, Quota::NONE.frames());
        let mut m = Metered::<_> {
            frames: CountingFrames::new(64),
            meter: &used,
        };
        let own = [(); 3].map(|()| m.alloc().expect("no limit"));
        for f in own {
            m.share(f, PageSize::Small); // a copy holds it too
        }
        m.free(own[0], PageSize::Small);
        m.free_run(own[1], 2);
        assert_eq!(used.used(), 3, "nothing came back");
        m.free(own[0], PageSize::Small);
        m.free_run(own[1], 2);
        assert_eq!(used.used(), 0, "all of it did");
    }

    /// At its limit a cell is told so, with memory left or none, and memory is
    /// not asked; below it, without memory, its limit refused nothing.
    #[test]
    fn a_limit_that_refuses_says_so_whatever_memory_is_left() {
        let _serial = serial();
        for none_left in [false, true] {
            let used = Meter::new(0, 2);
            let mut m = Metered::<_> {
                frames: CountingFrames::new(64),
                meter: &used,
            };
            let first = m.alloc().expect("within the limit");
            m.frames.limit = 1;
            assert_eq!(m.alloc(), None, "no memory");
            assert_eq!(m.frames.over_limit, 0, "not by the limit");
            m.frames.limit = 2;
            let second = m.alloc().expect("within the limit");
            m.frames.limit = if none_left { 2 } else { usize::MAX };
            assert_eq!(m.alloc(), None, "at the limit");
            assert_eq!(m.frames.over_limit, 1, "none left: {none_left}");
            for page in [first, second] {
                m.free(page, PageSize::Small);
            }
        }
    }

    /// Finding S30: a reference to a frame the kernel keeps (a page of
    /// its cache that the cell mapped) credits nothing when given back,
    /// however often; the cell's own frames and shared ones do.
    #[test]
    fn references_to_kept_frames_credit_nothing() {
        let _serial = serial();
        let used = Meter::new(0, 8);
        let mut m = Metered::<_> {
            frames: CountingFrames::new(64),
            meter: &used,
        };
        let own = m.alloc().expect("within quota");
        let kept = m.frames.alloc().expect("the kernel's");
        m.frames.kept.push(kept);
        for _ in 0..3 {
            m.share(kept, PageSize::Small); // mapped by the cell
            m.free(kept, PageSize::Small); // and unmapped
        }
        assert_eq!(used.used(), 1, "only its own frame is counted");
        let shared = m.alloc().expect("within quota");
        m.share(shared, PageSize::Small); // a fork's copy holds it too
        m.free(shared, PageSize::Small);
        assert_eq!(used.used(), 1, "a shared frame of its own credits");
        m.free(own, PageSize::Small);
        assert_eq!(used.used(), 0);
    }

    /// Frames that let a cell without a limit hold two.
    #[derive(Debug)]
    struct Two;

    impl Frames for Two {
        fn alloc(&mut self) -> Option<u64> {
            Some(0)
        }
        fn alloc_large(&mut self) -> Option<u64> {
            Some(0)
        }
        fn alloc_unlimited(&mut self, _: PageSize, holds: u64) -> Option<u64> {
            (holds <= 2).then_some(0)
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

    /// Without a limit, the source is told what the cell would hold and may
    /// refuse; a page of its snapshot is never refused so.
    #[test]
    fn a_cell_without_a_limit_is_refused_by_what_it_would_hold() {
        let used = Meter::new(1, u64::MAX);
        let mut m = Metered::<_> {
            frames: Two,
            meter: &used,
        };
        assert!(m.alloc().is_some());
        assert_eq!(m.alloc(), None);
        assert_eq!(m.alloc_large(), None);
        assert_eq!(used.used(), 2, "a refusal counts nothing");
        let mut back = Metered::<_, true> {
            frames: Two,
            meter: &used,
        };
        assert!(back.alloc().is_some());
        assert_eq!(used.used(), 3);
    }

    /// Channels of a cell that ended count for its parent, or in its module
    /// budget: what is set aside for them stays so, for queues.
    #[test]
    fn channels_of_a_cell_that_ended_count_above_it() {
        let _alone = serial();
        const ROOM: u64 = 3 * FRAME_SIZE;
        let both = || (RESERVE.frames(), RESERVE.promised());
        let parent = Meter::new(0, u64::MAX);
        RESERVE.add(parent.move_limit(50) + parent.move_budget(30, 0));
        let child = Meter::new(5, 20);
        assert!(child.charge_queue(ROOM));
        assert_eq!(both(), (95, 92));
        let aside = child.end();
        RESERVE.add(parent.move_limit(70) + parent.take_on(ROOM) - aside as i64);
        assert_eq!((both(), parent.used()), ((100, 97), 3));
        // Past its limit, it keeps them and is refused more.
        parent.set_limit(2);
        assert_eq!((both(), parent.charge_queue(1)), ((33, 30), false));
        parent.set_limit(70);
        parent.credit_queue(ROOM);
        assert_eq!((both(), parent.used()), ((100, 100), 0));
        // A module's: the sum stays, and what is its own.
        RESERVE.add(parent.move_budget(30, 3));
        assert_eq!((both(), parent.used()), ((100, 97), 0));
        RESERVE.add(parent.move_budget(30, 0));
        assert_eq!(both(), (100, 100));
        RESERVE.add(parent.move_budget(30, 3));
        drop(parent);
        assert_eq!(both(), (0, 0));
    }

    /// Frames that go from one meter's limit to another's stay set aside once.
    #[test]
    fn moved_limits_change_the_reserve_at_once() {
        let _serial = serial();
        let parent = Meter::new(10, 100);
        let child = Meter::new(1, u64::MAX);
        assert_eq!(RESERVE.frames(), 90);
        let given = child.move_limit(30) + parent.move_limit(70);
        assert_eq!((given, RESERVE.frames()), (-1, 90));
        RESERVE.add(given);
        assert_eq!((parent.limit(), child.limit()), (70, 30));
        RESERVE.add(child.move_limit(u64::MAX) + parent.move_limit(100));
        assert_eq!(RESERVE.frames(), 90);
    }

    /// A module budget is set aside beside the limit, which does not grow,
    /// and goes with the meter.
    #[test]
    fn a_module_budget_is_set_aside_with_its_cell() {
        let _serial = serial();
        let agent = Meter::new(10, 100);
        RESERVE.add(agent.move_limit(60) + agent.move_budget(40, 0));
        assert_eq!((agent.limit(), RESERVE.frames()), (60, 90));
        let module = Meter::new(0, u64::MAX);
        RESERVE.add(module.move_limit(30) + agent.move_budget(10, 0));
        assert_eq!((agent.budget(), RESERVE.frames()), (10, 90));
        drop(module);
        RESERVE.add(agent.move_budget(40, 0));
        assert_eq!(RESERVE.frames(), 90);
        drop(agent);
        assert_eq!(RESERVE.frames(), 0);
    }

    #[test]
    fn allocations_stop_at_the_limit_and_frees_make_room() {
        let _serial = serial();
        let frames = CountingFrames::new(64);
        let used = Meter::new(0, 3);
        let mut m = Metered::<_> {
            frames,
            meter: &used,
        };
        let a: Vec<u64> = (0..3).map(|_| m.alloc().expect("within quota")).collect();
        assert_eq!(m.alloc(), None, "past the quota");
        assert_eq!(m.alloc_large(), None, "a large page does not fit either");
        m.free(a[0], PageSize::Small);
        assert_eq!(used.used(), 2);
        assert!(m.alloc().is_some(), "a freed frame makes room");
        assert_eq!(
            m.frames.outstanding(),
            3,
            "nothing allocated past the quota"
        );
    }

    /// What a restored cell holds counts past its limit too: it takes
    /// nothing more, and what it then gives back is what was counted, never
    /// another's bytes.
    #[test]
    fn memory_a_cell_brings_counts_past_the_limit() {
        let _serial = serial();
        let used = Meter::new(1, 2);
        assert!(used.charge(FRAME_SIZE), "its files");
        used.bring(FRAME_SIZE + 1);
        assert_eq!(used.used(), 4, "past its limit of 2");
        assert!(!used.charge(FRAME_SIZE), "nothing more");
        used.credit(2);
        assert_eq!(used.used(), 3);
        used.credit(FRAME_SIZE - 1);
        assert_eq!(used.used(), 2, "its files still count");
        assert!(!used.charge(1));
    }

    /// A frame given back by a snapshot (change `incremental-suspend`) is
    /// counted as the cell's own, within its limit, and credited when it
    /// is freed.
    #[test]
    fn adopted_frames_count_within_the_limit() {
        let _serial = serial();
        let mut frames = CountingFrames::new(64);
        let given = frames.alloc().unwrap();
        let large = frames.alloc_large().unwrap();
        let used = Meter::new(0, 2);
        let mut m = Metered::<_> {
            frames,
            meter: &used,
        };
        assert!(m.adopt(given, PageSize::Small));
        assert_eq!(used.used(), 1);
        assert!(!m.adopt(large, PageSize::Large), "past the limit");
        assert_eq!(used.used(), 1, "nothing counted when refused");
        m.free(given, PageSize::Small);
        assert_eq!((used.used(), m.frames.outstanding()), (0, 1));
    }

    #[test]
    fn large_pages_count_512_frames() {
        let _serial = serial();
        let frames = CountingFrames::new(64);
        let used = Meter::new(0, 600);
        let mut m = Metered::<_> {
            frames,
            meter: &used,
        };
        let large = m.alloc_large().expect("fits");
        assert_eq!(used.used(), 512);
        assert_eq!(m.alloc_large(), None);
        m.free(large, PageSize::Large);
        assert_eq!(used.used(), 0);
    }

    #[test]
    fn credit_never_goes_below_zero() {
        let _serial = serial();
        // A child giving back a page it inherited was never charged for it.
        let mut frames = CountingFrames::new(64);
        let inherited = frames.alloc().unwrap();
        let used = Meter::new(0, 1);
        let mut m = Metered::<_> {
            frames,
            meter: &used,
        };
        m.free(inherited, PageSize::Small);
        assert_eq!(used.used(), 0);
        assert!(m.alloc().is_some());
        assert_eq!(m.alloc(), None);
    }

    #[test]
    fn kernel_memory_counts_in_whole_frames_with_the_pages() {
        let _serial = serial();
        let used = Meter::new(0, 3);
        let mut m = Metered::<_> {
            frames: CountingFrames::new(64),
            meter: &used,
        };
        assert!(m.charge(100), "a name takes a frame of the count");
        assert!(m.charge(FRAME_SIZE - 100), "and fills it");
        assert_eq!(used.used(), 1);
        let page = m.alloc().expect("within quota");
        assert!(m.charge(1));
        assert_eq!(used.used(), 3);
        assert!(!m.charge(FRAME_SIZE), "past the quota: nothing counted");
        assert_eq!(m.alloc(), None, "pages and kernel memory share it");
        m.credit(1);
        m.free(page, PageSize::Small);
        assert_eq!(used.used(), 1);
        m.credit(10 * FRAME_SIZE);
        assert_eq!(used.used(), 0, "never more given back than counted");
        used.set_used(2); // pages it inherited
        m.credit(FRAME_SIZE);
        assert_eq!(used.used(), 2, "kernel memory never credits pages");
    }

    #[test]
    fn the_reserve_holds_what_limits_leave() {
        let _serial = serial();
        let unlimited = Meter::new(5, Quota::NONE.frames());
        assert_eq!(RESERVE.frames(), 0, "no limit: nothing set aside");
        {
            let used = Meter::new(1, 4);
            assert_eq!(RESERVE.frames(), 3);
            let mut m = Metered::<_> {
                frames: CountingFrames::new(64),
                meter: &used,
            };
            let page = m.alloc().expect("within quota");
            assert!(m.charge(1));
            assert_eq!(RESERVE.frames(), 1, "taken out of what was set aside");
            m.free(page, PageSize::Small);
            assert_eq!(RESERVE.frames(), 2);
            used.set_limit(Quota::NONE.frames());
            assert_eq!(RESERVE.frames(), 0, "a limit removed sets nothing aside");
            used.set_limit(3);
            assert_eq!(RESERVE.frames(), 1);
            let mut frames = CountingFrames::new(64);
            frames.limit = 0;
            let mut empty = Metered::<_> {
                frames,
                meter: &used,
            };
            assert_eq!(empty.alloc(), None);
            assert_eq!(RESERVE.frames(), 1, "a failed allocation gives it back");
        }
        assert_eq!(RESERVE.frames(), 0, "a meter that goes gives it all back");
        drop(unlimited);
        RESERVE.hold(7);
        assert_eq!(RESERVE.frames(), 7);
        RESERVE.release(7);
        assert_eq!(RESERVE.frames(), 0);
    }

    /// What a cell holds out of what its limit leaves is promised to it once,
    /// before it counts it and after.
    #[test]
    fn a_cells_own_part_is_promised_once() {
        let _serial = serial();
        let used = Meter::new(0, 8);
        RESERVE.add(Reserve::with_own(6, 5));
        assert_eq!(Reserve::held_and_own(Reserve::with_own(6, 5)), (6, 5));
        assert_eq!((RESERVE.frames(), RESERVE.promised()), (8 + 6, 8 + 1));
        // Three frames counted are held as before, but not by the limit.
        assert_eq!(used.charge_own(2 * FRAME_SIZE + 1, 5), Some(3));
        assert_eq!((RESERVE.frames(), RESERVE.promised()), (5 + 6, 5 + 4));
        // Within a frame counted already nothing changes.
        assert_eq!(used.charge_own(1, 2), Some(0));
        // It may count more than what it holds as its own.
        assert_eq!(used.charge_own(3 * FRAME_SIZE, 2), Some(2));
        assert_eq!((RESERVE.frames(), RESERVE.promised()), (2 + 6, 2 + 6));
        assert_eq!(used.charge_own(3 * FRAME_SIZE, 0), None);
        assert_eq!((used.used(), RESERVE.frames()), (6, 2 + 6));
        RESERVE.add(-Reserve::with_own(6, 0));
        assert_eq!((RESERVE.frames(), RESERVE.promised()), (2, 2));
        drop(used);
        assert_eq!(RESERVE.frames(), 0);
    }

    /// What a cell gave back and what it never took both stay set aside at
    /// its end, for its parent.
    #[test]
    fn a_meter_that_ends_keeps_its_limit_set_aside() {
        let _serial = serial();
        let used = Meter::new(1, 4);
        let mut m = Metered::<_> {
            frames: CountingFrames::new(64),
            meter: &used,
        };
        let page = m.alloc().expect("within quota");
        assert!(m.charge(1));
        RESERVE.add(used.move_budget(5, 0));
        assert_eq!(RESERVE.frames(), 1 + 5);
        m.free(page, PageSize::Small);
        assert_eq!(used.end(), 4 + 5);
        assert_eq!(RESERVE.frames(), 4 + 5, "none of it free meanwhile");
        RESERVE.release(4 + 5);
        assert_eq!(Meter::new(5, Quota::NONE.frames()).end(), 0);
        assert_eq!(RESERVE.frames(), 0);
    }

    /// A cell of 8 frames restored lazily: its 5 pending ones leave no room
    /// for others, their restore changes neither the count nor, up to the
    /// limit, takes a frame that was not set aside, and is never refused.
    #[test]
    fn pages_to_restore_count_before_they_are_back() {
        let _serial = serial();
        let used = Meter::new(1, 8);
        used.bring(FRAME_SIZE + 1);
        used.expect(5, 0);
        assert_eq!((used.counted(), RESERVE.frames()), (8, 5));
        let mut m = Metered::<_> {
            frames: CountingFrames::new(64),
            meter: &used,
        };
        assert!(m.alloc().is_none() && !m.charge(FRAME_SIZE), "no room");
        assert_eq!(m.metered(), Some((8, 8)));
        for left in (0..5).rev() {
            used.restoring(0, || m.alloc()).expect("its own");
            assert_eq!((used.counted(), RESERVE.frames()), (8, left));
        }
        assert!(m.alloc().is_none(), "still full");
        // Past its limit it gets its page back, and nothing else.
        used.bring(FRAME_SIZE);
        used.expect(1, 0);
        let page = used.restoring(0, || m.alloc()).expect("its own");
        assert_eq!((used.counted(), RESERVE.frames()), (10, 0));
        m.free(page, PageSize::Small);
        used.credit(2 * FRAME_SIZE);
        assert_eq!((used.counted(), RESERVE.frames()), (7, 1));
        let page = m.alloc().expect("room again");
        // A page given back is the cell's too, expected or not.
        assert!(!m.adopt(page, PageSize::Small), "full");
        assert!(used.restoring(0, || m.adopt(page, PageSize::Small)));
        assert_eq!((used.counted(), RESERVE.frames()), (9, 0));
    }

    /// A cell past its limit with pages to restore keeps just those set
    /// aside, whatever it gives back or brings, and nothing once it ends.
    #[test]
    fn past_its_limit_only_pages_to_restore_are_set_aside() {
        let _serial = serial();
        for ends in [true, false] {
            let used = Meter::new(4, 8);
            used.expect(5, 0);
            assert_eq!((used.counted(), RESERVE.frames()), (9, 5));
            used.set_used(3);
            assert_eq!((used.counted(), RESERVE.frames()), (8, 5), "given back");
            used.set_used(2);
            assert_eq!((used.counted(), RESERVE.frames()), (7, 6), "room again");
            used.bring(3 * FRAME_SIZE);
            assert_eq!((used.counted(), RESERVE.frames()), (10, 5), "brought");
            if ends {
                RESERVE.release(used.end());
            }
            drop(used);
            assert_eq!(RESERVE.frames(), 0, "it ended");
        }
    }

    /// The same in a family, for a page that another member still holds.
    #[test]
    fn past_its_limit_a_shared_page_given_back_leaves_the_pot() {
        let _serial = serial();
        let used = Meter::family(8);
        used.set_used(4);
        let (copy, pot) = used.fork().expect("a family");
        RESERVE.add(pot);
        used.expect(5, 0);
        assert_eq!((used.counted(), RESERVE.frames()), (9, 5 + 3));
        used.gave_back(1, 0);
        assert_eq!((used.counted(), RESERVE.frames()), (8, 5 + 2));
        used.gave_back(1, 0);
        assert_eq!((used.counted(), RESERVE.frames()), (7, 6 + 1));
        used.gave_back(1, 0);
        used.gave_back(1, 1);
        copy.gave_back(3, 3);
        drop((used, copy));
        assert_eq!(RESERVE.frames(), 0, "both ended");
    }

    #[test]
    fn cpu_time_runs_out_at_the_quota() {
        let mut cell = crate::Cell::new(1, 0, 0, 0, 0);
        assert!(cell.charge_cpu(u64::MAX), "no quota: never runs out");
        cell.cpu_ns = 0;
        cell.quota.cpu_ns = 100;
        assert!(cell.charge_cpu(60));
        assert!(!cell.charge_cpu(40));
        assert_eq!(cell.cpu_ns, 100);
    }

    #[test]
    fn no_quota_is_the_kernels_limits() {
        let q = Quota::NONE;
        assert_eq!(q.files(), FILES_MAX);
        assert_eq!(Quota { files: 5000, ..q }.files(), FILES_MAX);
        assert_eq!(Quota { memory: 8191, ..q }.frames(), 1);
    }

    #[test]
    fn a_new_cell_holds_a_bounded_share_of_sockets() {
        let cell = crate::Cell::new(1, 0, 0, 0, 0);
        assert_eq!(cell.quota, Quota::default());
        assert_eq!(
            cell.quota,
            Quota {
                sockets: SOCKETS_DEFAULT,
                ..Quota::NONE
            }
        );
    }

    /// What is set aside for a resumed cell is what its limit leaves beside
    /// the frames its snapshot holds: the same before, while and after it
    /// adopts them, and more only once it gives them up.
    #[test]
    fn frames_in_the_snapshot_are_not_set_aside() {
        let _serial = serial();
        let before = RESERVE.frames();
        let aside = || RESERVE.frames() - before;
        let used = Meter::new(1, u64::MAX);
        used.expect(8, 6); // two page tables beside six pages
        RESERVE.add(used.move_limit(20));
        assert_eq!((aside(), used.counted()), (13, 9));
        let mut m = Metered::<_> {
            frames: CountingFrames::new(64),
            meter: &used,
        };
        let page = m.frames.alloc().expect("the snapshot's");
        assert!(used.restoring(1, || m.adopt(page, PageSize::Small)));
        assert_eq!((aside(), used.counted()), (13, 9), "adopted");
        used.restoring(1, || {
            assert!(m.adopt(page, PageSize::Small));
            m.unadopt(page, PageSize::Small);
        });
        assert_eq!((aside(), used.counted()), (13, 9), "adopted for nothing");
        used.restoring(0, || m.alloc()).expect("a table");
        assert_eq!((aside(), used.counted()), (12, 9), "a table is a new frame");
        used.expect_less(2, 2);
        assert_eq!((aside(), used.counted()), (14, 7), "given up");
        RESERVE.add(used.move_limit(Quota::NONE.frames()));
        assert_eq!(
            (aside(), used.counted()),
            (0, 3),
            "no limit, nothing expected"
        );
        used.expect(3, 3);
        RESERVE.add(used.move_limit(20));
        assert_eq!(aside(), 14, "limited again");
        assert_eq!(used.end(), 20);
        assert_eq!(aside(), 20, "for its parent");
        RESERVE.release(20);
        assert_eq!(aside(), 0);
    }
}
