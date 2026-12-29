//! Parked cells (change `park-idle-cells`, design D3 and D4): a waiting
//! cell's page tables freed, what they mapped kept as a list
//! ([`rhizo_mm::cow::Parked`]), and built again when it runs or the host operates on it.

use super::*;
use core::fmt::Write;

impl Host {
    /// Parks live cell `id` (design D4): frees its page tables, keeping the
    /// frames they map, with their permissions and references, in a list.
    /// It keeps its place in the scheduler and wakes as before. `false`,
    /// changing nothing, if it is not waiting in the scheduler (it has a
    /// runnable thread, a CPU runs it, it is a template or not live), is
    /// parked already, or the list does not fit in memory.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code, reason = "in-kernel tests"))]
    pub fn park(&mut self, id: u32) -> bool {
        self.locked(|s| s.sched.find_mut(id).is_some_and(|live| park(live)))
    }

    /// Whether live cell `id` is parked.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code, reason = "in-kernel tests"))]
    pub fn is_parked(&mut self, id: u32) -> bool {
        self.locked(|s| s.sched.find(id).is_some_and(|l| l.parked.is_some()))
    }

    /// Whether the host parks waiting cells by itself when memory runs low
    /// (design D4; on by default). Off, memory fills as it did before
    /// parking: what `density.oom_cells` measures.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn park_under_pressure(&mut self, on: bool) {
        self.locked(|s| s.pressure = if on { Pressure::On } else { Pressure::Off });
    }
}

/// Parking under memory pressure (design D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pressure {
    /// Never: cells are parked only on request.
    Off,
    /// Waiting cells are parked, the least likely to run soon first, while
    /// free memory is below the watermark.
    On,
    /// Every waiting cell was parked and memory is still low: each cell is
    /// parked as it starts to wait, with no search, until memory is above
    /// the watermark again.
    Swept,
}

/// Parks waiting cells of `s` while free memory is below the watermark
/// (design D4), once an allocation for cells found it so
/// ([`memory::LOW`]): those without a deadline and those whose deadline
/// is furthest first, or only cell `id`, just filed, once all the others
/// are parked; never one with a memory limit ([`yields`]).
#[cold]
#[inline(never)]
pub(super) fn relieve(s: &mut Shared, id: u32) {
    if s.pressure == Pressure::Off {
        return;
    }
    if !memory::low() {
        s.pressure = Pressure::On;
        return;
    }
    if s.pressure == Pressure::Swept {
        if let Some(live) = s.sched.find_mut(id) {
            yields(live);
        }
        return;
    }
    let mut low = true;
    s.sched.least_urgent(|live| {
        if yields(live) {
            low = memory::low();
        }
        low
    });
    if low {
        s.pressure = Pressure::Swept;
    }
}

/// Parks `live` under pressure, unless its memory is set aside for it (it
/// has a memory limit, design D4 of `add-cell-hierarchy`): tables it gave
/// back would go to the others, and it could not take them again.
fn yields(live: &mut Live) -> bool {
    live.frames.limit() >= Quota::NONE.frames() && park(live)
}

/// Parks `live`, a cell in the scheduler that no CPU runs (see
/// [`Host::park`]). Only its own tables change, and only counts it holds
/// alone, so no [`SHARING`]. Its tag's translations are dropped on each
/// CPU's next entry into it.
pub(super) fn park(live: &mut Live) -> bool {
    if live.parked.is_some() || live.cell.threads.is_runnable() {
        return false;
    }
    // This CPU may still be on the cell's tables: the last one it ran,
    // left only when another CPU could take it next. Nothing may walk
    // them once freed; the next entry loads the cell's new root.
    user::leave_user();
    let pt = PageTable::<Format>::from_root(live.cell.root);
    let limited = live.frames.limit() < Quota::NONE.frames();
    let list = match live.frames.is_family() || limited {
        // Its end takes what it still counts for pages others hold.
        true => pt.park(&mut DirectMap, &mut cell_frames(&live.frames)),
        false => pt.park(&mut DirectMap, &mut KernelFrames),
    };
    let Ok(list) = list else {
        return false;
    };
    live.cell.root = 0;
    live.clean = 0;
    live.parked = Some(list);
    if limited {
        live.frames.expect_tables(tables(live));
    }
    true
}

/// The page tables `live` takes as it is unparked, if it is parked.
pub(super) fn tables(live: &Live) -> u64 {
    live.parked.as_ref().map_or(0, |list| list.tables())
}

/// Those of them that `live` counts already: without a limit its tables are
/// not credited as it is parked, nor counted as it is unparked. One with a
/// limit has them set aside, and a family counts them only as they are taken.
pub(super) fn counted_tables(live: &Live) -> u64 {
    match live.frames.is_family() || live.frames.limit() < Quota::NONE.frames() {
        true => 0,
        false => tables(live),
    }
}

/// What [`unpark`] did.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unparked {
    /// Memory cannot hold its tables: it stays parked.
    Refused,
    /// It has its tables (it may not have been parked).
    Back,
    /// It has its tables back, and notices were kept for it meanwhile
    /// (`signals::keep_notice`): its taker posts them (`signals::post_kept`),
    /// outside the scheduler's lock, before any newer one.
    Kept,
}

/// Builds `live`'s tables again if it is parked: the same frames,
/// permissions and references under a new root. [`Unparked::Refused`],
/// leaving it parked, if memory cannot hold its tables.
pub(super) fn unpark(live: &mut Live) -> Unparked {
    match unpark_at_once(live, false) {
        Unparked::Refused => unpark_with_room(live),
        tried => tried,
    }
}

#[cold]
#[inline(never)]
fn unpark_with_room(live: &mut Live) -> Unparked {
    let needs = needs(live);
    let again = || Some(unpark_at_once(live, true)).filter(|&tried| tried != Unparked::Refused);
    with_room(needs, again).unwrap_or(Unparked::Refused)
}

/// What cells must be able to take for the tables of `live`, if it is parked:
/// bytes, and the frames it then holds, if its meter says so. None where a
/// limit has set them aside.
pub(super) fn needs(live: &Live) -> (u64, u64) {
    let count = match live.frames.limit() < Quota::NONE.frames() {
        true => 0,
        false => tables(live),
    };
    let holds = match live.frames.is_family() {
        true => live.frames.used() + count,
        false => 0,
    };
    (count * FRAME_SIZE, holds)
}

/// [`unpark`] under the scheduler's lock: refused at once where that would
/// wait or drop images. The caller does so without the lock, then tries
/// again, as `last`. Out of line: an operation on a cell that is not
/// parked carries none of it.
#[inline(never)]
pub(super) fn unpark_at_once(live: &mut Live, last: bool) -> Unparked {
    let Some(list) = live.parked.take() else {
        return Unparked::Back;
    };
    let mut frames = ImageFrames::new(last);
    let half = user::cell_kernel_half();
    let meter = &live.frames;
    let limited = meter.limit() < Quota::NONE.frames();
    let built = match limited || meter.is_family() {
        true => {
            let mut frames = Metered::<_> { frames, meter };
            let build = || list.unpark(&mut DirectMap, &mut frames, &half);
            match limited {
                true => meter.restoring(0, build), // those set aside for it
                false => build(),
            }
        }
        false => list.unpark(&mut DirectMap, &mut frames, &half),
    };
    match built {
        Ok(pt) => {
            live.cell.root = pt.root();
            live.tries_at.set(0);
            match signals::has_kept(live.cell.id) {
                true => Unparked::Kept,
                false => Unparked::Back,
            }
        }
        Err((list, _)) => {
            live.parked = Some(list);
            Unparked::Refused
        }
    }
}

/// How soon a parked cell refused its tables tries for them again, at the
/// earliest.
const RETRY_NS: u64 = 10_000_000;

/// The time between two tries, whichever cells they are of: what they take of
/// a CPU does not grow with the cells that wait.
const GAP_NS: u64 = 100_000;

/// The last time given to a try.
static LAST_TRY: AtomicU64 = AtomicU64::new(0);

/// [`unpark`] of a cell picked to run. One refused before is refused again
/// without building any, unless memory holds all of them: a try costs the
/// same whatever the size of the cell. If another CPU takes it first, the cell
/// waits for its next try. What a limit set aside is there.
pub(super) fn unpark_to_run(live: &mut Live) -> Unparked {
    if live.tries_at.get() == 0 || live.frames.limit() < Quota::NONE.frames() {
        return unpark(live);
    }
    let (bytes, holds) = needs(live);
    match image::waiting_cell_may_hold(bytes, holds) {
        true => unpark_at_once(live, false),
        false => Unparked::Refused,
    }
}

/// When a parked cell refused its tables tries again: after those refused
/// before it.
fn next_try() -> u64 {
    let soonest = now_ns() + RETRY_NS;
    let after = |last: u64| Some(soonest.max(last + GAP_NS));
    let last = LAST_TRY.fetch_update(Ordering::Relaxed, Ordering::Relaxed, after);
    soonest.max(last.unwrap_or(0) + GAP_NS)
}

/// `live`, picked to run, was refused its tables: it waits for its next try.
#[cold]
#[inline(never)]
pub(super) fn refused(live: &mut Live) {
    #[cfg(feature = "ktest")]
    REFUSED.fetch_add(1, Ordering::Relaxed);
    live.tries_at.set(next_try());
    say_waits();
}

/// When a parked cell refused its tables tries for them again
/// ([`next_try`]); 0 for any other cell. Counted in [`WAITING`] while set,
/// also as its cell ends.
#[derive(Debug, Default)]
pub(super) struct TriesAt(u64);

impl TriesAt {
    pub(super) fn get(&self) -> u64 {
        self.0
    }

    fn set(&mut self, at: u64) {
        match (self.0, at) {
            (0, 1..) => _ = WAITING.fetch_add(1, Ordering::Relaxed),
            (1.., 0) if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 => {
                TOLD.store(0, Ordering::Relaxed);
            }
            _ => {}
        }
        self.0 = at;
    }
}

impl Drop for TriesAt {
    fn drop(&mut self) {
        self.set(0);
    }
}

/// Parked cells that wait for memory for their tables.
static WAITING: AtomicU32 = AtomicU32::new(0);

/// How many the console was last told of; 0 once none waits.
static TOLD: AtomicU32 = AtomicU32::new(0);

/// Tells the console how many cells wait for memory, if that changed since
/// its last line, once a second at most. Asked at each refusal, so that a
/// change within that second is told after it.
fn say_waits() {
    static SAID: AtomicU64 = AtomicU64::new(0);
    let waiting = WAITING.load(Ordering::Relaxed);
    if waiting == TOLD.load(Ordering::Relaxed) {
        return;
    }
    let (now, said) = (now_ns(), SAID.load(Ordering::Relaxed));
    if said != 0 && now < said + 1_000_000_000
        || (SAID.compare_exchange(said, now, Ordering::Relaxed, Ordering::Relaxed)).is_err()
    {
        return;
    }
    TOLD.store(waiting, Ordering::Relaxed);
    #[cfg(feature = "ktest")]
    LINES.fetch_add(1, Ordering::Relaxed);
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
        "cells: {waiting} parked, waiting for free memory to run on; ending a cell frees its own"
    );
}

/// Files `live`, parked and out of the scheduler, as it was. Refused its
/// tables, or with notices kept for it, it waits for its next try, whatever
/// its threads wait for: a change on a socket nudges it, which it sees then.
#[cold]
#[inline(never)]
pub(super) fn file_parked(s: &mut Shared, mut live: Box<Live>) {
    nudge(s, &mut live);
    let id = live.cell.id;
    if live.tries_at.get() <= now_ns() {
        return match signals::has_kept(id) {
            true => drop(s.sched.place(live)), // tries now
            false => file(s, None, live),
        };
    }
    let at = live.tries_at.get();
    live.ready = Ready::event(at);
    s.sched.sleep(live, at);
    if memory::LOW.load(Ordering::Relaxed) {
        relieve(s, id);
    }
}

/// Tries `take` again, refused memory for a parked cell's tables, what
/// [`needs`] says of it from what cells may take, once there may be more: what
/// is kept loaded gives way if that serves it (design D5 of
/// `drop-only-what-serves`), closing sockets do, then as the rounds of a
/// balloon report come back. Called with no lock held, so `take` takes the
/// scheduler's for each try only: the cell keeps its place there, and what
/// wakes it meanwhile finds it.
#[cold]
#[inline(never)]
pub(super) fn with_room<T>(
    (bytes, holds): (u64, u64),
    mut take: impl FnMut() -> Option<T>,
) -> Option<T> {
    let missing = || match bytes {
        0 => 0,
        _ => memory::missing(bytes, holds),
    };
    image::giving_way(false, missing, &mut take).or_else(|| {
        closing_gives_way(0);
        memory::after_report(take)
    })
}

/// [`unpark`] for a look at `live`'s memory under the scheduler's lock,
/// where kept notices cannot be posted: `false`, leaving it parked, if
/// any wait for it, or if its tables do not fit.
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub(super) fn unpark_to_look(live: &mut Live) -> bool {
    !(live.parked.is_some() && signals::has_kept(live.cell.id)) && unpark(live) == Unparked::Back
}

/// Drops the memory of `live`, ending, if it is parked: what its tables
/// would have held. `false` if it is not parked.
pub(super) fn release(live: &mut Live) -> bool {
    let Some(list) = live.parked.take() else {
        return false;
    };
    sharing(live.shares, || {
        list.release::<Format>(&mut DirectMap, &mut cell_frames(&live.frames))
    });
    true
}

/// Times a parked cell was refused its tables as a CPU ran it (tests).
#[cfg(feature = "ktest")]
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// Lines the console had of cells that wait for memory (tests).
#[cfg(feature = "ktest")]
static LINES: AtomicU64 = AtomicU64::new(0);

/// What the in-kernel tests do from another CPU to a cell the host is
/// operating on.
#[cfg(feature = "ktest")]
impl Host {
    /// Times parked cells were refused their tables as CPUs ran them.
    pub fn tables_refused() -> u64 {
        REFUSED.load(Ordering::Relaxed)
    }

    /// Times what is kept loaded was looked through in vain for cells that
    /// wait, after the first refusal of each.
    pub fn looks_in_vain() -> u64 {
        image::IN_VAIN.load(Ordering::Relaxed)
    }

    /// What a program does that others start: what is kept loaded has to be
    /// looked through again.
    pub fn something_loaded() {
        image::look_again();
    }

    /// Lines the console had of cells that wait for memory, and how many
    /// cells the last one said.
    pub fn waits_told() -> (u64, u32) {
        (LINES.load(Ordering::Relaxed), TOLD.load(Ordering::Relaxed))
    }

    /// Wakes cell `id` as a change of a socket it waits on does.
    pub fn socket_changed(&mut self, id: u32) {
        self.locked(|s| NET.with(|_| sched::wake_one(s, 0, now_ns(), id)));
    }

    /// Runs `f` with other CPUs able to reach the cells, as during a run,
    /// through [`look_from_here`].
    pub fn beside_others<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        sched::RUNNING.store(&raw const self.shared as u64, Ordering::Release);
        self.others = true;
        let r = f(self);
        self.others = false;
        sched::RUNNING.store(0, Ordering::Release);
        r
    }
}

/// What this CPU does as it looks for cells during a run: those whose
/// deadline passed wake, and so does cell `id`, as for a socket of its that
/// changed. Waits for [`Host::beside_others`] to start, then 50 ms more for
/// what it runs to be under way; what that is must end after this look.
#[cfg(feature = "ktest")]
pub fn look_from_here(id: u32) {
    let shared = loop {
        match sched::RUNNING.load(Ordering::Acquire) {
            0 => core::hint::spin_loop(),
            at => break at as *const Global<Shared>,
        }
    };
    crate::balloon::hold_a_while();
    // SAFETY: the address of the `shared` of the host `beside_others`
    // borrows, which outlives this look (above).
    let shared = unsafe { &*shared };
    let (cpu, now) = (crate::arch::cpu::index(), now_ns());
    shared.with(|s| {
        s.sched.wake_due(cpu, now, |_| ());
        NET.with(|_| sched::wake_one(s, cpu, now, id));
    });
}
