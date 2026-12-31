//! The scheduler loop every CPU runs: taking a cell, giving it back,
//! waking sleepers and idling until the next deadline.

use super::*;
use rhizo_cap::Tree;

/// The scheduler of a host's cells.
pub(super) type Sched = Scheduler<Box<Live>, Option<Fair>>;

/// What the CPUs running a host's cells share (design D3 of
/// `add-smp-scheduling`), behind one lock taken only to take a cell, give
/// one back, or find, take or put back a cell for a host operation. A cell
/// taken out runs on one CPU (or a gang), which owns it until it gives it
/// back.
#[derive(Debug)]
pub(super) struct Shared {
    /// The live cells that are not running: one run queue per CPU, and the
    /// sleepers (spec `scheduling`); round robin, or by weight once the
    /// tree needs it, and within exclusive CPU sets once a domain has one
    /// ([`Host::reshare`]).
    pub(super) sched: Sched,
    /// Cells that ended since the host last looked ([`Host::collect`]).
    pub(super) ended: Vec<(Finished, u64)>,
    /// Cells taken out of `sched`, running on a CPU.
    pub(super) running: usize,
    /// CPUs waiting for work in the current run (bit `n` for CPU `n`).
    pub(super) idle: u32,
    /// The current run is over: CPUs give their cells back and stop.
    pub(super) stopping: bool,
    /// The last running cell stopped, or a cell ended, while the boot CPU
    /// was not idle: its next take looks first (its stop condition may
    /// hold now), as no wake-up told it.
    pub(super) look: bool,
    /// Cells woken by a socket change while they were not in the waiting
    /// set (running, or about to be filed): their threads waiting on
    /// descriptors look again when they are next taken or given back
    /// (design D2 of `add-socket-wait-queues`).
    pub(super) nudged: BTreeSet<u32>,
    /// Cells taken out whose threads run on several CPUs (design D1 of
    /// `add-parallel-threads`).
    pub(super) gangs: Gangs<GangPtr>,
    /// The idle CPU whose timer covers the earliest deadline (design D1 of
    /// `add-tickless-idle`).
    pub(super) timer: IdleTimer,
    /// The cell each CPU runs, alone or as part of a gang (0: none): the
    /// CPUs a host operation on it stops (design D2 of `host-ops-per-cell`).
    pub(super) on_cpu: [u32; MAX_CPUS],
    /// The cell [`CLAIM`] names, given back by the last CPU that ran it.
    pub(super) claimed: Option<Box<Live>>,
    /// Parking under memory pressure (design D4 of `park-idle-cells`).
    pub(super) pressure: park::Pressure,
    /// The cells walks over a subtree stopped, neither in `sched` nor
    /// running (design D3 of `tree-in-parts`).
    pub(super) closing: Closing,
}

impl Shared {
    /// The live cells: queued, asleep, running or stopped.
    pub(super) fn live(&self) -> usize {
        self.sched.len() + self.running + self.closing.len()
    }

    /// Live cell `id` that no CPU runs, where it is: in the scheduler, or
    /// stopped by a walk, found through `tree`.
    #[inline(always)]
    pub(super) fn find_mut(&mut self, tree: Option<&Tree>, id: u32) -> Option<&mut Box<Live>> {
        // Asked first: the scheduler looks through every queue for a cell it
        // does not have.
        if let Some(tree) = tree
            && let Some(live) = self.closing.find_mut(tree, id)
        {
            return Some(live);
        }
        self.sched.find_mut(id)
    }
}

/// The cell a host operation waits for while a CPU runs it (0: none): the
/// CPUs running it give it back at their next interrupt, into
/// [`Shared::claimed`] instead of the scheduler (design D2 of
/// `host-ops-per-cell`). Cell identifiers are never reused, so one word
/// serves every host.
pub(super) static CLAIM: AtomicU32 = AtomicU32::new(0);

/// When each CPU took the cell it runs, past which the cell's long calls give
/// up the CPU (design D1 of `bound-long-calls`). Once the slice is counted,
/// the complement of when it ended. Only CPU `n` writes and reads entry `n`
/// (those that run a gang each have their own), so relaxed accesses are
/// enough.
static TAKEN: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// [`TAKEN`] of each CPU's slice before: the next counts from its end if that
/// was counted, so that putting a cell back and taking one count too (change
/// `charge-slices-whole`). Once the slice is counted, the complement of when
/// it started.
static BEFORE: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// `cpu` takes a cell at `now`.
#[inline(always)]
pub(super) fn start_slice(cpu: usize, now: u64) {
    let before = TAKEN[cpu].load(Ordering::Relaxed);
    BEFORE[cpu].store(before, Ordering::Relaxed);
    TAKEN[cpu].store(now, Ordering::Relaxed);
}

/// When `cpu` took the cell it runs.
pub(super) fn taken(cpu: usize) -> u64 {
    TAKEN[cpu].load(Ordering::Relaxed)
}

/// The length and end of the slice `cpu` ran, ending now, from the end of the
/// one before it; the same again if asked again. Charged to the cell while
/// cells share by weight and against its CPU quota.
#[inline(always)]
pub(super) fn slice(cpu: usize) -> (u64, u64) {
    let taken = TAKEN[cpu].load(Ordering::Relaxed);
    let before = BEFORE[cpu].load(Ordering::Relaxed);
    // From the end of the one before, whose complement this is, to `taken`.
    if taken.wrapping_add(before).wrapping_add(1) > GAP_NS {
        return slice_apart(cpu, taken, before);
    }
    end_slice(cpu, !before)
}

/// [`slice`] when the one before did not end just before: long before, or not
/// counted; or when this one is counted already.
#[cold]
#[inline(never)]
fn slice_apart(cpu: usize, taken: u64, before: u64) -> (u64, u64) {
    let counted = |time: u64| time >> 63 != 0;
    if counted(taken) {
        return (!taken - !before, !taken);
    }
    let start = match counted(before) {
        true => slice_start(!before, taken),
        false => taken,
    };
    BEFORE[cpu].store(!start, Ordering::Relaxed);
    end_slice(cpu, start)
}

/// The slice of `cpu`, which started at `start`, ends now: its length and end.
#[inline(always)]
fn end_slice(cpu: usize, start: u64) -> (u64, u64) {
    let end = now_ns();
    TAKEN[cpu].store(!end, Ordering::Relaxed);
    (end.wrapping_sub(start), end)
}

/// Whether a host operation waits for cell `id`.
pub(super) fn claimed(id: u32) -> bool {
    CLAIM.load(Ordering::Relaxed) == id
}

/// Wakes the CPUs in `mask` (bit `n` for CPU `n`).
pub(super) fn wake_cpus(mask: u32) {
    if mask == 0 {
        return;
    }
    for cpu in 0..crate::smp::count() {
        if mask & (1 << cpu) != 0 {
            crate::smp::wake(cpu);
        }
    }
}

/// What a CPU does next ([`take`]).
pub(super) enum Take {
    /// Run this cell, picked at this time.
    Run(Box<Live>, u64),
    /// Run a thread of this running cell, nudged or not
    /// ([`Shared::nudged`]).
    Join(GangPtr, bool),
    /// Wait for work until this time (or a wake-up, or for ever).
    Wait(Option<u64>),
    /// Cells ended that the boot CPU has not looked at: look first (its
    /// stop condition may hold now). On any CPU: look for a cell again,
    /// the one found is stopped.
    Look,
    /// No cell can ever run again in this run.
    Done,
    /// The run is over.
    Stop,
}

/// How a cell comes back from its slice ([`give_back`]).
#[derive(Clone, Copy)]
pub(super) enum Back {
    /// Preempted or yielding: runnable again.
    Requeue,
    /// Its threads block: runnable or asleep, as they say.
    File,
    /// Parked, its tables refused: as it was.
    Parked,
    /// It ended.
    End(Ending),
    /// Its thread made another: other CPUs may run them (design D2 of
    /// `add-parallel-threads`).
    Share,
}

/// The idle CPUs to wake (bit `n` for CPU `n`; 0 for none, as between runs)
/// for what the boot CPU, working for the host, leaves to them: the lowest
/// if a cell is runnable, and one to cover the earliest deadline
/// ([`cover_sleepers`]).
pub(super) fn left_by_host(s: &mut Shared) -> u32 {
    idle_for_runnable(s) | cover_sleepers(s)
}

/// The idle secondary CPU to wake (bit `n` for CPU `n`; 0 for none) so that
/// it holds a timer for the earliest deadline, if no CPU does.
pub(super) fn cover_sleepers(s: &mut Shared) -> u32 {
    let others = s.idle & !1;
    if others == 0 {
        return 0;
    }
    let next = next_wake(s, 0, now_ns());
    s.timer.cover(next, others).map_or(0, |cpu| 1 << cpu)
}

/// The lowest idle secondary CPU if a cell is runnable (bit `n` for CPU
/// `n`). With exclusive sets, one for each class of CPUs that has runnable
/// cells.
fn idle_for_runnable(s: &Shared) -> u32 {
    let others = s.idle & !1;
    if s.sched.sets().is_some() {
        return s.sched.wanting(others.into(), None) as u32;
    }
    if others != 0 && s.sched.runnable() > 0 {
        others & others.wrapping_neg()
    } else {
        0
    }
}

/// Whether the boot CPU, which waited until `now`, has something to do that
/// a wake-up tells it of: a cell that ended, a run that is over, a request,
/// a cell to run, or a deadline well past with no idle CPU's timer armed. A
/// cell to run and a changed socket count only with no cell running: else a
/// CPU that runs one looks at its slice's end.
#[cfg(feature = "ktest")]
pub(super) fn left_to_boot(s: &Shared, now: u64) -> bool {
    let runnable = match s.sched.sets() {
        Some(_) => s.sched.wanting(1, None) != 0,
        None => s.sched.runnable() > 0,
    };
    !s.ended.is_empty()
        || s.look
        || ASKED.load(Ordering::Relaxed)
        || s.running == 0 && runnable
        || s.running == 0 && WOKEN.load(Ordering::Acquire)
        || s.timer.armed().is_none()
            && next_wake(s, 0, now).is_some_and(|at| at + super::host::WATCH_NS / 2 <= now)
}

/// The CPUs that run cell `id` (bit `n` for CPU `n`).
pub(super) fn running_on(s: &Shared, id: u32) -> u32 {
    if id == 0 {
        return 0; // no cell's number
    }
    (0..MAX_CPUS)
        .filter(|&cpu| s.on_cpu[cpu] == id)
        .fold(0, |mask, cpu| mask | 1 << cpu)
}

/// Takes the next cell for `cpu`: the first of its queue or one stolen
/// (`oldest`: the one that has waited longest anywhere, for a single CPU
/// stepping through every cell).
pub(super) fn take(shared: &Global<Shared>, cpu: usize, oldest: bool) -> Take {
    let _p = cost::scope(Part::Sched);
    let _timed = prof::Timed::new(Count::SchedCycles);
    shared.with(|s| {
        if s.stopping {
            s.idle &= !(1 << cpu);
            return Take::Stop;
        }
        let now = now_ns();
        wake_woken(s, cpu, || now);
        let before = s.sched.arrivals();
        if prof::on() {
            // When each due cell joins a queue, for its latency.
            let q = if oldest { 0 } else { cpu };
            s.sched
                .wake_due(q, now, |live| live.ready = live.ready.due(now));
        }
        let mut next = if oldest {
            s.sched.next_oldest(now)
        } else {
            s.sched.next(cpu, now)
        };
        // The cells of a closing subtree do not run (design D3 of
        // `tree-in-parts`).
        if !s.closing.is_empty() && next.is_some() {
            next = next.and_then(|live| stop(s, live));
            if next.is_none() {
                stopped(s, cpu, now, before);
                return Take::Look;
            }
        }
        if s.idle & !(1 << cpu) != 0 && s.sched.sets().is_some() {
            wake_classes(s, cpu, now);
        }
        if let Some(mut live) = next {
            nudge(s, &mut live);
            live.ready.ran(now);
            live.ready = Ready::default();
            s.running += 1;
            s.on_cpu[cpu] = live.cell.id;
            start_slice(cpu, now);
            s.idle &= !(1 << cpu);
            if s.idle != 0 || s.timer.armed().is_some() {
                cover(s, cpu, now, before);
            }
            return Take::Run(live, now);
        }
        if !oldest && let Some(gang) = join(s, cpu, now) {
            s.on_cpu[cpu] = gang.1;
            start_slice(cpu, now); // the last CPU to leave gives the cell back
            s.idle &= !(1 << cpu);
            if s.idle != 0 || s.timer.armed().is_some() {
                cover(s, cpu, now, before);
            }
            let nudged = !s.nudged.is_empty() && s.nudged.remove(&gang.1);
            return Take::Join(gang, nudged);
        }
        // The boot CPU looks at ended cells, and requests on kernel
        // endpoints, before it waits: with nothing to run its wait may last
        // until the network card wants polling, hours away, and the host
        // would not see the cell end or the request.
        if cpu == 0
            && (!s.ended.is_empty()
                || core::mem::take(&mut s.look)
                || ASKED.load(Ordering::Relaxed))
        {
            return Take::Look;
        }
        // Under the lock: a CPU giving a cell back sees this bit and wakes
        // this one, so no wake-up is lost between here and the wait: the
        // interrupt stays pending until then. Set before `next_wake`, which
        // counts the deadlines an idle CPU may run; nobody else reads it
        // before the lock is let go.
        s.idle |= 1 << cpu;
        let wake = next_wake(s, cpu, now);
        // A timer it held covers nothing any more: it looks again.
        s.timer.leave(cpu);
        if s.running == 0 && prof::on() {
            prof::nothing_runs(now);
        }
        // A cell queued for another class of CPUs (exclusive sets) will run:
        // one of them looks after this one lets go of the lock, as each is
        // either idle, and `wake_classes` woke one, or on its way here, with
        // no cell (`running` counts those). They all take part in a run, but
        // none in a step (`oldest`), which must not wait for them.
        let elsewhere = || !oldest && s.sched.runnable() > 0;
        if s.running == 0 && wake.is_none() && !elsewhere() {
            // Only parked cells are left: nothing will wake them (but the
            // network card, or the end of the run).
            return Take::Done;
        }
        // Its timer only if no other idle CPU's covers the deadline.
        Take::Wait(s.timer.idle(cpu, wake))
    })
}

/// With exclusive CPU sets (design D17 of `add-cell-hierarchy`), the
/// cells `cpu` just woke may run only on another class of CPUs: wakes the
/// lowest idle CPU of each class with runnable cells, and of each gang
/// `cpu` may not join that offers something at `now` (its timer may have
/// covered the deadline). Out of line, and only asked while another CPU
/// idles.
#[cold]
#[inline(never)]
fn wake_classes(s: &Shared, cpu: usize, now: u64) {
    let idle = u64::from(s.idle & !(1 << cpu));
    let mut wake = s.sched.wanting(idle, None);
    for g in s.gangs.offering(now) {
        let may = s.sched.allowed(g.1);
        if may & 1 << cpu == 0 && open(&s.sched, &s.closing, g) {
            wake |= idle & may & (idle & may).wrapping_neg();
        }
    }
    wake_cpus(wake as u32);
}

/// A gang `cpu` joins at `now`: one of a cell it may run (design D17 of
/// `add-cell-hierarchy`) and no used-up cap holds (design D2 of
/// `charge-gangs`).
fn join(s: &mut Shared, cpu: usize, now: u64) -> Option<GangPtr> {
    let (sched, closing) = (&s.sched, &s.closing);
    let may = |g: GangPtr| sched.allowed(g.1) & 1 << cpu != 0 && open(sched, closing, g);
    s.gangs.join_where(cpu, now, may)
}

/// Whether CPUs may join `g`: no used-up cap holds it, no walk stops it.
fn open(sched: &Sched, closing: &Closing, g: GangPtr) -> bool {
    !sched.held(g.1) && !closing.stops(g.1)
}

#[cfg(any(feature = "ktest", feature = "control"))]
impl Host {
    /// Whether a cell is ready for this CPU, the boot one: queued, or run by
    /// other CPUs with threads left for more. One that a change of its
    /// sockets woke counts, whoever made it: it joins the queue here. So
    /// does one whose sleep ended, for any CPU: this one's next look for a
    /// cell queues it.
    pub fn wants_cpu(&self) -> bool {
        self.lend(); // a wake-up may be a stopped cell's
        self.shared.with(|s| {
            let now = now_ns();
            wake_woken(s, 0, || now);
            let gang = |g: GangPtr| s.sched.allowed(g.1) & 1 != 0 && open(&s.sched, &s.closing, g);
            s.sched.is_wanted(0)
                || s.sched.next_wake().is_some_and(|at| at <= now)
                || s.gangs.offering(now).any(gang)
        })
    }

    /// Whether any CPU runs a cell or could: each stops while the boot one
    /// answers the host, so requests hold them all up (design D2 of
    /// `requests-leave-the-cpu`).
    pub fn any_ready(&self) -> bool {
        self.lend(); // as above
        self.shared.with(|s| {
            let now = now_ns();
            wake_woken(s, 0, || now);
            s.running > 0
                || s.sched.runnable() > 0
                || s.sched.next_wake().is_some_and(|at| at <= now)
        })
    }

    /// Whether requests may be answered now: cells had their slice since
    /// those `turn` counts, or none is ready.
    pub fn may_ask(&self, turn: &rhizo_sched::Turn) -> bool {
        turn.is_due() || !self.any_ready()
    }
}

/// The earliest deadline of the cells that are not running, but for the
/// gangs no idle CPU may join for it: those a used-up cap holds or a walk
/// stops, and those whose exclusive CPUs are all busy (each looks at its
/// slice's end, or as it goes idle). A deadline that has come at `now` and `cpu` may not join
/// for counts no more: `wake_classes` just woke a CPU that may.
fn next_wake(s: &Shared, cpu: usize, now: u64) -> Option<u64> {
    let idle = u64::from(s.idle);
    let gangs = s.gangs.next_wake(|g, at| {
        let may = s.sched.allowed(g.1);
        let ours = at > now || may & 1 << cpu != 0;
        may & idle != 0 && ours && open(&s.sched, &s.closing, g)
    });
    match (s.sched.next_wake(), gangs) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
    .filter(|&t| t != u64::MAX)
}

/// `cpu` took work: wakes an idle CPU so that its timer covers the
/// earliest deadline, if none does (design D1 of `add-tickless-idle`), and,
/// if its look at the sleepers (`before` it, that many had joined a queue)
/// made several cells runnable, one for each beyond the first (change
/// `wake-idle-cpus`): nobody else was told of them. Under the host's lock:
/// rare, only with a CPU idle. Out of line, so that taking a cell with none
/// costs a test.
#[cold]
#[inline(never)]
fn cover(s: &mut Shared, cpu: usize, now: u64, before: u64) {
    if s.idle == 0 {
        // No CPU idles: busy CPUs look at every slice's end. Only an idle
        // CPU holds the timer, so it was this one, if any.
        s.timer = IdleTimer::new();
        return;
    }
    s.timer.leave(cpu);
    let next = next_wake(s, cpu, now);
    let mut wake = s.timer.cover(next, s.idle).map_or(0, |other| 1 << other);
    let due = s.sched.arrivals() - before;
    // With exclusive sets, `wake_classes` did so.
    if due > 1 && s.sched.sets().is_none() {
        let mut idle = s.idle;
        for _ in 1..due.min(MAX_CPUS as u64) {
            wake |= idle & idle.wrapping_neg();
            idle &= idle.wrapping_sub(1);
        }
    }
    wake_cpus(wake);
}

/// `cpu` filed the cell it took as stopped, and looks again at once: the
/// sleepers its look queued are the others' too.
#[cold]
#[inline(never)]
fn stopped(s: &mut Shared, cpu: usize, now: u64, before: u64) {
    s.idle &= !(1 << cpu);
    if s.idle != 0 || s.timer.armed().is_some() {
        cover(s, cpu, now, before);
    }
}

/// Wakes the cells whose sockets changed since the last call (design D2 of
/// `add-socket-wait-queues`): a waiting one joins `cpu`'s queue and makes
/// its calls again; any other is nudged ([`Shared::nudged`]). Called under
/// the host's lock, so a cell filed to wait cannot miss its wake-up.
#[inline(always)]
fn wake_woken(s: &mut Shared, cpu: usize, now: impl FnOnce() -> u64) {
    // Set under the sockets' lock after a change woke waiters: clear, it
    // means nothing waits to be drained (a change after this load sets it
    // again, for the next drain, which comes before its cell is filed).
    if WOKEN.swap(false, Ordering::Acquire) {
        wake_all(s, cpu, now());
    }
}

/// [`wake_woken`] once a change woke waiters: out of line, so that taking
/// and giving back a cell carry none of it.
#[inline(never)]
fn wake_all(s: &mut Shared, cpu: usize, now: u64) {
    // Lock order: the host's, then the sockets.
    NET.with(|net| {
        // Input sent to a cell wakes it: it is in its standard input first.
        deliver_waiting(s, net);
        net.drain_woken(|id| wake_one(s, cpu, now, id))
    });
    if any_freed() {
        wake_freed(s, cpu, now);
    }
}

/// Wakes cell `id`, or nudges it: under the sockets' lock too.
#[inline(always)]
pub(super) fn wake_one(s: &mut Shared, cpu: usize, now: u64, id: u32) {
    wake_and(s, cpu, now, id, |_| ());
}

/// [`wake_one`], and `then` on the cell if it waits.
#[inline(always)]
fn wake_and(s: &mut Shared, cpu: usize, now: u64, id: u32, then: impl Fn(&mut Live)) {
    let look = |live: &mut Box<Live>| {
        live.cell.threads.wake_io();
        then(live);
        live.ready = live.ready.net_change(now);
        live.io_woken = prof::on();
    };
    if s.sched.wake(cpu, id, look) {
        return;
    }
    // Stopped, it takes the wake-up where it is.
    if !s.closing.is_empty()
        && let Some(live) = lent_tree().and_then(|t| s.closing.find_mut(t, id))
    {
        look(live);
        return;
    }
    s.nudged.insert(id);
}

/// [`wake_all`] of the cells that wait for a file lock, or for other
/// processes of their crew. Out of line: a
/// socket's wake-up carries none of it.
#[cold]
#[inline(never)]
fn wake_freed(s: &mut Shared, cpu: usize, now: u64) {
    let freed = take_freed();
    NET.with(|_| {
        for id in freed {
            wake_and(s, cpu, now, id, turn_ended);
        }
    });
}

/// Lets the threads of `live` waiting on descriptors look again if a
/// socket they waited on changed while the cell was out of the waiting set.
#[inline(always)]
pub(super) fn nudge(s: &mut Shared, live: &mut Live) {
    if !s.nudged.is_empty() {
        nudged(s, live);
    }
}

/// [`nudge`] while cells are nudged: out of line, as [`wake_all`].
#[cold]
#[inline(never)]
fn nudged(s: &mut Shared, live: &mut Live) {
    if s.nudged.remove(&live.cell.id) {
        // Input sent to it while it ran (task 2.5 of `add-cell-hierarchy`).
        take_input(live);
        live.cell.threads.wake_io();
        disk_looked(live);
        turn_ended(live);
    }
}

/// Waits for work: until `wake`, or a wake-up interrupt. Without `wake`,
/// the CPU's timer is off for the wait (design D2 of `add-tickless-idle`):
/// another idle CPU's timer covers the earliest deadline, or there is none.
pub(super) fn wait(wake: Option<u64>) {
    prof::add(Count::IdleLooks, 1);
    let _p = cost::scope(Part::Idle);
    // Memory freed before the VM goes quiet is reported a second later
    // (design D8 of `park-idle-cells`).
    match crate::balloon::idle(wake, crate::arch::cpu::index(), now_ns) {
        Some(at) => idle_until(at),
        None => {
            irq::stop_tick();
            prof::idle(crate::smp::idle);
            irq::start_tick();
        }
    }
    cost::after_idle();
}

/// How long the cell that ends on each CPU took to free, until the CPU hands it
/// in: here, so that putting back any other cell carries nothing of it.
static FREED: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// Puts `live`, back from a slice on `cpu`, where `how` says, and wakes an
/// idle CPU that has something to do because of it: another runnable cell
/// to take, or the boot CPU to see a cell end or the last one stop.
pub(super) fn give_back(shared: &Global<Shared>, cpu: usize, mut live: Box<Live>, how: Back) {
    let _p = cost::scope(Part::Sched);
    let _timed = prof::Timed::new(Count::SchedCycles);
    // The cell back, and whether it is filed (else requeued).
    let (ended, back) = match how {
        Back::End(ending) => {
            let id = live.cell.id;
            let limited = live.cell.quota.cpu_ns != u64::MAX;
            let (others, timed) = shared.with(|s| {
                s.nudged.remove(&id);
                // Its last slice, without its teardown (design D3 of
                // `charge-gangs`).
                charge_if_shared(s, cpu, id);
                s.sched.uncount(id);
                (s.idle & !(1 << cpu), limited || s.sched.takes_slices())
            });
            if others != 0 {
                pass_on_woken(shared, cpu);
            }
            let from = timed.then(now_ns);
            let finished = end(live, ending);
            let freed = from.map_or(0, |from| now_ns() - from);
            FREED[cpu].store(freed, Ordering::Relaxed);
            (Some(finished), None)
        }
        Back::Requeue => {
            // Else as `take` left it: the default.
            if prof::on() {
                live.ready = ready_now();
            }
            (None, Some((live, false)))
        }
        Back::File | Back::Share => (None, Some((live, true))),
        // Apart, so that no other way back carries it.
        Back::Parked => {
            shared.with(|s| back_parked(s, cpu, live));
            (None, None)
        }
    };
    let was_end = ended.is_some();
    // One critical section puts the cell back and does the bookkeeping.
    let wake = shared.with(|s| {
        if let Some((live, filed)) = back {
            // A requeued cell's woken cells and nudge wait for the next take.
            if filed {
                wake_woken(s, cpu, now_ns);
            }
            if claimed(live.cell.id) {
                charge_if_shared(s, cpu, live.cell.id);
                s.claimed = Some(live);
            } else if filed {
                file(s, Some(cpu), live);
            } else {
                s.sched.requeue_charged(cpu, live, || slice(cpu));
            }
        }
        s.running -= 1;
        s.on_cpu[cpu] = 0;
        if let Some(finished) = ended {
            s.ended.push((finished, FREED[cpu].load(Ordering::Relaxed)));
        }
        let others = s.idle & !(1 << cpu);
        if others != 0 && s.sched.sets().is_some() {
            within_classes(s, cpu, others, was_end)
        } else if s.sched.runnable() > 1 && others != 0 {
            others & others.wrapping_neg() // the lowest idle CPU
        } else if was_end || (s.running == 0 && !s.sched.has_runnable()) {
            // The boot CPU checks whether the run is over: woken if it
            // idles, else at its next take (it gave this cell back itself:
            // it looks next anyway).
            s.look |= cpu != 0;
            others & 1
        } else {
            0
        }
    });
    wake_cpus(wake);
}

/// Wakes the cells the one that ends on `cpu` woke, and another CPU, if it
/// idles, for what is runnable: they do not wait for its memory to be free
/// (change `wake-before-freeing`). Out of line and in a hold of its own, so
/// that putting back any other cell carries nothing of it.
#[cold]
#[inline(never)]
fn pass_on_woken(shared: &Global<Shared>, cpu: usize) {
    wake_cpus(shared.with(|s| {
        let others = s.idle & !(1 << cpu);
        wake_woken(s, cpu, now_ns);
        match s.sched.sets() {
            Some(_) => s.sched.wanting(others.into(), None) as u32,
            None if others != 0 && s.sched.runnable() > 0 => others & others.wrapping_neg(),
            None => 0,
        }
    }));
}

/// Puts back `live`, refused its tables on `cpu`: as it was, or to the host
/// that waits for it.
#[cold]
#[inline(never)]
fn back_parked(s: &mut Shared, cpu: usize, live: Box<Live>) {
    charge_if_shared(s, cpu, live.cell.id);
    match claimed(live.cell.id) {
        true => s.claimed = Some(live),
        false => park::file_parked(s, live),
    }
}

/// [`give_back`]'s CPUs to wake with exclusive CPU sets (design D17 of
/// `add-cell-hierarchy`), among the idle CPUs `others`: the lowest of each
/// class with a runnable cell `cpu` does not take next, and the boot CPU
/// if a cell ended or nothing is left.
#[cold]
#[inline(never)]
fn within_classes(s: &mut Shared, cpu: usize, others: u32, was_end: bool) -> u32 {
    let wake = s.sched.wanting(others.into(), Some(cpu)) as u32;
    let over = was_end || (s.running == 0 && s.sched.runnable() == 0);
    s.look |= over && cpu != 0;
    wake | if over { others & 1 } else { 0 }
}

/// [`charge`], only while cells share by weight or their time is counted.
#[inline(always)]
pub(super) fn charge_if_shared(s: &mut Shared, cpu: usize, id: u32) {
    if s.sched.takes_slices() {
        charge(s, cpu, id);
    }
}

/// Charges cell `id` the slice it just ran on `cpu`, before it is put back
/// (design D23 of `add-cell-hierarchy`): a subtree past its CPU cap leaves
/// the run queues until its period ends, and its count grows if it has one
/// (design D2 of `show-cell-usage`). Only while either is on.
#[inline(never)]
fn charge(s: &mut Shared, cpu: usize, id: u32) {
    let (ns, now) = slice(cpu);
    s.sched.charge(cpu, id, ns, now);
}

/// Files a cell whose threads may all wait: runnable if one of its threads
/// can run (back on `cpu`'s queue, or on the shortest for a cell new to the
/// scheduler), else asleep until its earliest deadline, or parked for good
/// when none of its threads has one (design D2 of `add-threads`). A cell
/// waiting on descriptors waits for a socket it looked at to change (design
/// D2 of `add-socket-wait-queues`). Back on `cpu`, its slice is charged.
///
/// Looking at each of several threads is the cell's CPU time too, and grows
/// with them: it is counted, and the slice charged after it ([`looked`]). For
/// one thread it is a fixed time, and the slice is charged before.
pub(super) fn file(s: &mut Shared, cpu: Option<usize>, mut live: Box<Live>) {
    let id = live.cell.id;
    // Whether the looks count.
    let mut looks = false;
    if let Some(cpu) = cpu {
        if live.cell.threads.len() > 1 {
            looks = true;
        } else {
            charge_if_shared(s, cpu, id);
        }
    }
    nudge(s, &mut live);
    if cpu.is_none() && live.parked.is_none() {
        // New to the scheduler (forked, resumed, woken by the host), it is
        // on no wait queue yet: its threads make their calls again. A parked
        // one is on them still, and to run it would take its tables.
        live.cell.threads.wake_io();
    }
    if live.cell.threads.is_runnable() {
        if looks {
            looked(s, cpu, &mut live);
        }
        live.ready = ready_now();
        match cpu {
            Some(cpu) => s.sched.requeue(cpu, live),
            None => s.sched.place(live),
        };
    } else if live.cell.threads.waits_on_io() || waits_for_turn(&live) {
        // Woken by a socket change or its earliest deadline.
        let wake = live.cell.threads.wake_at();
        if looks {
            looked(s, cpu, &mut live);
        }
        live.ready = Ready::event(wake.unwrap_or(0));
        s.sched.wait(id, live, wake);
    } else {
        let wake = live.cell.threads.wake_at().unwrap_or(u64::MAX);
        if looks {
            looked(s, cpu, &mut live);
        }
        live.ready = Ready::event(if wake == u64::MAX { 0 } else { wake });
        s.sched.sleep(live, wake);
    }
    if memory::LOW.load(Ordering::Relaxed) {
        park::relieve(s, id);
    }
}

/// After the looks of [`file`] at `live`, back on `cpu`: its slice ends now.
/// If they use up its quota, it ends with its next slice. Out of line: a cell
/// with one thread carries none of it.
#[inline(never)]
fn looked(s: &mut Shared, cpu: Option<usize>, live: &mut Live) {
    let Some(cpu) = cpu else {
        return;
    };
    if live.cell.quota.cpu_ns != u64::MAX {
        // Counted up to its end so far.
        let (counted, end) = slice(cpu);
        let (whole, _) = end_slice(cpu, end - counted);
        live.cell.charge_cpu(whole - counted);
    }
    charge_if_shared(s, cpu, live.cell.id);
}

/// Runnable since now, for the workloads' latencies (nothing while they
/// are not measured: no clock read).
fn ready_now() -> Ready {
    if prof::on() {
        Ready::queued(now_ns())
    } else {
        Ready::default()
    }
}

/// Ends `live`: drops the CPU's hold on its address space and FP/SIMD
/// state, frees its memory and its tag, and returns what the host keeps of
/// it. Then gives the kernel heap's free pages back if enough of
/// its allocations went since its last trim (design D2 of `add-heap-trim`).
pub(super) fn end(live: Box<Live>, ending: Ending) -> Finished {
    #[cfg(feature = "ktest")]
    super::budgets::drag(live.cell.id);
    let _p = cost::scope(Part::Teardown);
    let ended = {
        let mut live = *live;
        if fp_owner() >> 32 == live.cell.id as u64 {
            set_fp_owner(FP_STALE);
        }
        // The program an `execve` was loading: it is in no cell's tables.
        sharing(live.shares, || {
            let frames = &mut cell_frames(&live.frames);
            live.abi.give_up_exec::<Format>(&mut DirectMap, frames);
        });
        if !park::release(&mut live) {
            user::release_user(live.cell.root, live.tag);
            let (pt, meter) = (PageTable::from_root(live.cell.root), &live.frames);
            let counted = meter.is_limited() || meter.is_family();
            sharing(live.shares, || match counted {
                true => destroy_limited(pt, meter),
                false => space::destroy(pt, &mut DirectMap, &mut KernelFrames),
            });
        }
        let fs = match live.fs {
            CellFiles::One(fs) => fs,
            CellFiles::Crew(_) => leave_crew(&mut live),
        };
        release_sockets(&fs, live.cell.id, ending != Ending::Suspended);
        signals::forget_kept(live.cell.id);
        // Its queues go first: their part of the limit is then free to be
        // set aside for its parent (`Meter::end`).
        let files = leave_files(&mut live.frames, fs);
        let Captured {
            bytes: output,
            lost,
        } = live.output.unwrap_or_default();
        let finished = Finished {
            id: live.cell.id,
            ending,
            output,
            lost,
            short: live.short,
            cpu_ns: live.cell.cpu_ns,
            #[cfg(feature = "ktest")]
            cpus: live.cpus,
            #[cfg(feature = "ktest")]
            peak: live.peak,
            aside: u32::try_from(live.frames.end()).unwrap_or(u32::MAX),
        };
        match ending {
            Ending::Suspended => memory::settle_aside(files),
            _ => memory::RESERVE.shift(files, 0),
        }
        free_tag(live.tag);
        finished
    };
    crate::heap::trim_if_due();
    crate::balloon::report_if_due();
    ended
}

/// Drops the files `fs` of the cell of `meter`; the frames that were set
/// aside for its blocks others still hold ([`Meter::leave_files`]).
#[inline(always)]
pub(super) fn leave_files(meter: &mut Meter, fs: Fs) -> u64 {
    match meter.shares_files() {
        true => meter.leave_files(fs.leave()),
        false => 0,
    }
}

/// Frees the memory of a cell with a limit, which ends: what it gives back
/// is set aside at once, as it is its parent's (`Meter::end`). Out of line:
/// other cells' ends stay as short as they were.
#[inline(never)]
fn destroy_limited(pt: PageTable<Format>, meter: &Meter) {
    space::destroy(pt, &mut DirectMap, &mut cell_frames(meter));
}

/// In-kernel tests: the scheduler of the host running cells, 0 while none
/// does.
#[cfg(feature = "ktest")]
pub(super) static RUNNING: AtomicU64 = AtomicU64::new(0);

/// Whether this CPU holds the scheduler's lock.
#[cfg(feature = "ktest")]
pub(super) fn is_held_here() -> bool {
    let shared = RUNNING.load(Ordering::Acquire) as *const Global<Shared>;
    // SAFETY: set only while `Host::run` or `Host::step` borrows the host,
    // and cells' calls, which ask this, run only then.
    unsafe { shared.as_ref() }.is_some_and(Global::is_held_here)
}

/// What a secondary CPU runs during [`Host::run`]: cells from the shared
/// scheduler until the run stops, with its preemption tick on.
pub(super) fn run_cpu(shared: u64) -> u64 {
    // SAFETY: `Host::run` passes the address of its `shared`, and waits for
    // this function to return before it returns itself, so the reference is
    // valid for the whole call; `Global` serializes access.
    let shared = unsafe { &*(shared as *const Global<Shared>) };
    let cpu = crate::arch::cpu::index();
    irq::start_tick();
    loop {
        match take(shared, cpu, false) {
            Take::Run(live, now) => run_slice(shared, cpu, live, now, true),
            Take::Join(gang, nudged) => join_gang(shared, cpu, gang, nudged),
            Take::Wait(wake) => wait(wake),
            Take::Look => {}
            Take::Done => wait(None),
            Take::Stop => break,
        }
    }
    irq::stop_tick();
    0
}

/// The CPUs whose TLB holds nothing stale for a cell once this CPU has
/// flushed (all of them when flushes are broadcast, design D5).
pub(super) fn flushed_on(cpu: usize) -> u32 {
    if user::TLB_FLUSH_IS_BROADCAST {
        u32::MAX
    } else {
        1 << cpu
    }
}

/// In-kernel tests: the cell last flushed for in each TLB (one stands for
/// all when flushes are broadcast), by tag. Kept apart from the cells' own
/// marks, to check them.
#[cfg(feature = "ktest")]
static HOLDERS: [[AtomicU32; user::TAGS]; TLBS] =
    [const { [const { AtomicU32::new(0) }; user::TAGS] }; TLBS];
#[cfg(feature = "ktest")]
const TLBS: usize = if user::TLB_FLUSH_IS_BROADCAST {
    1
} else {
    MAX_CPUS
};

/// In-kernel tests: the TLB of `cpu` in [`HOLDERS`].
#[cfg(feature = "ktest")]
fn tlb_of(cpu: usize) -> usize {
    if user::TLB_FLUSH_IS_BROADCAST { 0 } else { cpu }
}

/// In-kernel tests: `cpu` flushed `tag` for cell `id`.
#[cfg(feature = "ktest")]
pub(super) fn held_by(cpu: usize, tag: u16, id: u32) {
    HOLDERS[tlb_of(cpu)][tag as usize].store(id, Ordering::SeqCst);
}

/// In-kernel tests: `cpu` enters cell `id`. Without a flush, the tag must
/// have been flushed there for no other cell since (change `one-tag-pool`).
#[cfg(feature = "ktest")]
pub(super) fn check_holder(cpu: usize, tag: u16, id: u32, flush: bool) {
    if flush {
        return held_by(cpu, tag, id);
    }
    let last = HOLDERS[tlb_of(cpu)][tag as usize].load(Ordering::SeqCst);
    assert!(
        tag == 0 || last == id,
        "CPU {cpu} enters cell {id} unflushed: cell {last} had tag {tag} last"
    );
}

/// The CPUs whose TLB holds nothing stale for a cell once the kernel,
/// running on this CPU, flushed some of its translations: none with KPTI,
/// where the kernel's flushes cannot reach the cell's PCID (design D3 of
/// `add-kpti`), so each CPU flushes it on its next entry.
pub(super) fn flushed_by_kernel_on(cpu: usize) -> u32 {
    if user::stale_everywhere() {
        0
    } else {
        flushed_on(cpu)
    }
}

/// Waits without running anything until monotonic time `wake`.
pub(super) fn idle_until(wake: u64) {
    let now = now_ns();
    if wake <= now {
        return;
    }
    if irq::available() {
        prof::idle(|| irq::wait_ns(wake - now));
        // Only benchmark kernels measure how late waits end (design D3 of
        // `steady-workload-timings`): nothing on other kernels' idle path.
        #[cfg(feature = "bench-cell")]
        prof::wait_late(now_ns().saturating_sub(wake));
        #[cfg(feature = "ktest")]
        prof::WAITS.with(|w| w.iter_mut().for_each(|w| w.push((wake, now_ns()))));
    } else {
        while now_ns() < wake {
            core::hint::spin_loop();
        }
    }
}
