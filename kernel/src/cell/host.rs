//! The host of cells: spawning them, running them on every CPU until a
//! condition holds, and collecting how they ended.

use super::*;
use rhizo_cap::{Actor, Tree};

/// A cell that ended, with its captured output.
#[derive(Debug)]
pub struct Finished {
    pub id: u32,
    pub ending: Ending,
    pub output: Vec<u8>,
    /// How many bytes it printed after the last take that were not kept.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub lost: u64,
    /// Why, if it ended for want of memory.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub short: Option<Short>,
    /// The CPU time it used, while it had a quota on it.
    pub cpu_ns: u64,
    /// The CPUs it ran on (bit `n` for CPU `n`).
    #[cfg(feature = "ktest")]
    pub cpus: u32,
    /// Most CPUs that ran its threads at the same time.
    #[cfg(feature = "ktest")]
    pub peak: u32,
    /// The frames its limit and module budget still set aside, until its end
    /// is applied to the tree: never more than the machine has.
    pub(super) aside: u32,
}

/// Moved as eight registers' worth: larger, every move is a call.
#[cfg(not(feature = "ktest"))]
const _: () = assert!(size_of::<Finished>() <= 64);

/// The end of a cell, to be applied to the tree ([`Host::settle`]).
#[derive(Debug)]
pub(super) struct End {
    pub(super) id: u32,
    /// How long it took to free, in ns, for its parent to pay.
    pub(super) freed: u64,
    /// The CPU time it used.
    pub(super) cpu_ns: u64,
    /// The frames still set aside for it, which its parent gets back.
    pub(super) aside: u64,
}

/// A cell waiting suspended in a snapshot.
#[derive(Debug)]
pub(super) struct Suspended {
    pub(super) id: u32,
    /// The CPU time it had used.
    pub(super) cpu_ns: u64,
    /// The frames counted for it.
    pub(super) frames: u64,
    /// For a cell without a limit, the frames a first one counts and the page
    /// tables it is resumed with ([`Host::count_suspended`]).
    pub(super) first: (u64, u64),
    /// The bytes of kernel memory counted for it, their frames in `frames`.
    pub(super) heap: u64,
    /// How many of them are for queues (`Meter::queue`).
    pub(super) queues: u64,
    /// The file data among what it has that is not in `heap`, which counts
    /// this note of it.
    pub(super) uncounted: Option<Box<rhizo_fs::Uncounted>>,
    /// The sockets it holds.
    pub(super) sockets: u32,
    /// The records of its crew, of which it is the only one, if it may have
    /// processes.
    pub(super) crew: Option<alloc::sync::Arc<Crew>>,
    /// Its limits changed since: the snapshot has the old ones.
    pub(super) resized: bool,
}

impl Suspended {
    /// The bytes of `heap` for the note in `uncounted`.
    pub(super) fn note(&self) -> u64 {
        self.uncounted.as_ref().map_or(0, |u| u.bytes())
    }
}

/// How often an idle boot CPU looks at a run's stop condition in in-kernel
/// tests ([`Host::wait_unwatched`]).
#[cfg(feature = "ktest")]
pub(super) const WATCH_NS: u64 = 10_000_000;

/// How many of those looks found something to do that nothing announced,
/// since last asked. A line to read, never a reason to pass or fail a test:
/// on a busy machine a wake-up may be on its way for longer than a look
/// waits for it.
#[cfg(feature = "ktest")]
static UNANNOUNCED: AtomicU32 = AtomicU32::new(0);

/// Takes the count of [`UNANNOUNCED`] looks.
#[cfg(feature = "ktest")]
pub fn take_unannounced() -> u32 {
    UNANNOUNCED.swap(0, Ordering::Relaxed)
}

/// The cells of the machine: the live ones in the shared scheduler (or on
/// the CPU running them), ended ones kept until the caller looks at them.
/// [`run`](Self::run) uses every CPU. Every other operation acts on one
/// cell with all its threads stopped, between runs or, from `run`'s stop
/// condition, during one: then only the CPUs running that cell stop, and
/// only until it is back in the scheduler (design D1 of
/// `host-ops-per-cell`).
#[derive(Debug)]
pub struct Host {
    pub(super) shared: Global<Shared>,
    /// Whether cells share the CPUs by weight or within exclusive CPU sets
    /// (designs D23 and D17 of `add-cell-hierarchy`): whether the tree
    /// shapes the scheduler, kept here so that a tree change on round
    /// robin tests one field, no lock.
    pub(super) by_weight: bool,
    /// Whether the scheduler has the cells' shares: unless all that shapes
    /// it is exclusive CPU sets.
    pub(super) shares: bool,
    /// The domains with an exclusive CPU set, the root that has it, and it.
    pub(super) sets: Vec<(u32, u32, u64)>,
    /// When to compute again the shares an end found no memory for, and how
    /// long that is after the last try.
    pub(super) late: Option<(u64, u64)>,
    /// Of the time that work at a cell's cost takes ([`Host::at_cost_of`]),
    /// what others pay already.
    pub(super) paid: u64,
    /// While cells share by weight and round robin would give each the same:
    /// when it is round robin again, if that still holds.
    pub(super) even_at: Option<u64>,
    /// How long the scheduler took to learn the tree as cells came to share
    /// by weight, the last time.
    pub(super) learnt_in: u64,
    /// How often that was (in-kernel tests).
    #[cfg(feature = "ktest")]
    pub(super) learnt: u32,
    /// How often it learnt the whole tree for any reason (in-kernel tests).
    #[cfg(feature = "ktest")]
    pub(super) learnt_whole: u32,
    /// Cells that may enter before the scheduler's queues need more room:
    /// this many at least.
    pub(super) room_left: usize,
    pub(super) finished: Vec<Finished>,
    /// Frozen cells and their files: never run, only forked (spec `fork`,
    /// templates).
    pub(super) templates: Vec<(Cell, Fs, WxRanges)>,
    /// Those of `templates` whose zero pages are still to be marked, and
    /// from which address on ([`mark_zeros`](Self::mark_zeros)).
    pub(super) unmarked: Vec<(u32, u64)>,
    /// The snapshot with the files of the cell being resumed, if a save reads
    /// it ([`beside`](Self::beside)).
    pub(super) lent: Option<Snapshot>,
    /// The module table: templates registered as modules (design D4 of
    /// `add-cell-modules`).
    pub(super) modules: Vec<modules::Module>,
    /// Adds waiting for their approver, and the cells approving their
    /// children's (design D2 of `add-cell-modules`): none until the first.
    pub(super) approvals: Option<Box<modules::Approvals>>,
    /// When the network card is to be polled next, and what its last poll
    /// said: nanoseconds until it wants polling (design D4 of
    /// `add-virtio-net`; `None`: no card). The boot CPU polls it.
    pub(super) wire_due: u64,
    pub(super) wire_delay: Option<u64>,
    /// The card's address after its last poll.
    pub(super) wire_addr: Option<[u8; 4]>,
    /// Longest the boot CPU waits in [`run`](Self::run) before it looks at
    /// its stop condition again, even with nothing to run (a control
    /// kernel's poll of the serial line, design D4 of `add-control-plane`).
    look_every: Option<u64>,
    /// Whether the boot CPU waits as outside in-kernel tests: see
    /// [`wait_unwatched`](Self::wait_unwatched).
    #[cfg(feature = "ktest")]
    unwatched: bool,
    /// Whether its cells get no tag ([`new_untagged`](Self::new_untagged)).
    untagged: bool,
    /// The output [`output`](Self::output) copied last.
    pub(super) peeked: Vec<u8>,
    /// Whether other CPUs run cells: during a run on several CPUs (see
    /// [`locked`](Self::locked)).
    pub(super) others: bool,
    /// Whether the boot CPU, in a run's stop condition, still counts among
    /// the CPUs that look after sleeping and runnable cells
    /// ([`hand_over`](Self::hand_over)).
    looks_after: bool,
    /// The members of a bundle are being placed: their signals' senders keep
    /// the numbers they had until each member has its own.
    pub(super) bundling: bool,
    /// The time limit of the current run ([`run_until`](Self::run_until)):
    /// the boot CPU never waits past it (design D1 of
    /// `fix-lost-wakeup-smp`).
    until: Option<u64>,
    /// The ownership tree of every cell: live, suspended and templates
    /// (spec `cell-hierarchy`). System calls read it, under the sockets'
    /// lock, to check the handles they move.
    pub(super) tree: TreeCell,
    /// The handles of every cell (design D9 of `add-cell-hierarchy`),
    /// which system calls change too, under the sockets' lock.
    pub(super) grants: GrantsCell,
    /// Cells suspended into a snapshot the caller holds, whose node waits
    /// for their resume.
    pub(super) suspended: Vec<Suspended>,
    /// Cells that ended, their end not yet applied to the tree, and the CPU
    /// time each used.
    pub(super) ends: Vec<End>,
    /// The walks open over subtrees (module `walks`).
    pub(super) walks: Walks,
    /// Ends are being applied (not again from inside).
    pub(super) settling: bool,
    /// What this host's reserved roots hold of the kernel's sockets and
    /// cell table (design D4 of `add-cell-hierarchy`), counted in
    /// [`RESERVED_SOCKETS`] and [`RESERVED_CELLS`].
    pub(super) reserved: rhizo_cap::Limits,
    /// Frames set aside for reserved roots by [`admits`](Self::admits) until
    /// their meters do ([`put_aside`](Self::put_aside)).
    pub(super) admitted: i64,
    /// The meters of cells with a memory limit that do not run (suspended,
    /// children frozen into templates, copies being restored): what their
    /// limits leave stays set aside (design D4).
    pub(super) held_aside: Vec<(u32, Meter)>,
    /// Standard signals sent to suspended cells, bounded per cell (design
    /// D8 of `add-signals`), posted at their resume.
    pub(super) held_signals: rhizo_cell::signals::Held,
    /// Templates published, and dropped ones still shared (design D21 of
    /// `add-cell-hierarchy`).
    pub(super) published: Published,
    /// The CPU time counted of cells suspended since
    /// [`left_counts`](Self::left_counts).
    #[cfg(any(feature = "ktest", feature = "control"))]
    pub(super) left_counts: Vec<(u32, usage::Kept)>,
}

/// Words of a running cell's memory ([`Host::watch`]), read through the
/// direct map: their address there, and how many.
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
#[derive(Debug, Clone, Copy)]
pub struct Watched(u64, usize);

#[cfg(any(feature = "ktest", feature = "bench-cell"))]
impl Watched {
    /// Word `i`, as the cell's code changes it on another CPU; only while
    /// the cell keeps the frame ([`Host::watch`]).
    ///
    /// # Panics
    /// If `i` is not one of the words watched.
    pub fn word(&self, i: usize) -> &AtomicU64 {
        assert!(i < self.1, "word {i} is not watched");
        // SAFETY: `Host::watch` found the words aligned, inside one frame of
        // the cell, mapped writable; the direct map maps every frame of RAM
        // read-write, and the cell accesses these words only atomically
        // (`progress`), so reading them as atomics races with nothing.
        unsafe { &*((self.0 + 8 * i as u64) as *const AtomicU64) }
    }
}

/// What [`Host::try_take`] found: the cell, with its wake time if it slept,
/// or the CPUs that run it.
type Tried = Result<(Box<Live>, Option<u64>), u32>;

/// In place of the CPUs that run a cell: memory cannot hold its tables. No
/// set of [`MAX_CPUS`] CPUs is this one.
const REFUSED: u32 = u32::MAX;

/// What a host operation needs of a parked cell's tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tables {
    /// Nothing: it stays parked.
    Leave,
    /// To have them back.
    Back,
    /// The same, after a refusal ([`park::unpark_at_once`]'s `last`).
    Last,
}

impl Host {
    /// An empty host for every CPU online.
    pub fn new() -> Self {
        Self {
            shared: Global::new(Shared {
                sched: Scheduler::switchable(crate::smp::count()),
                ended: Vec::new(),
                look: false,
                running: 0,
                idle: 0,
                stopping: false,
                nudged: BTreeSet::new(),
                gangs: Gangs::new(),
                timer: IdleTimer::new(),
                on_cpu: [0; MAX_CPUS],
                claimed: None,
                closing: Closing::new(),
                pressure: park::Pressure::On,
            }),
            finished: Vec::new(),
            templates: Vec::new(),
            unmarked: Vec::new(),
            lent: None,
            modules: Vec::new(),
            approvals: None,
            wire_due: 0,
            wire_delay: None,
            wire_addr: None,
            look_every: None,
            #[cfg(feature = "ktest")]
            unwatched: false,
            untagged: false,
            peeked: Vec::new(),
            others: false,
            looks_after: false,
            bundling: false,
            by_weight: false,
            shares: false,
            sets: Vec::new(),
            late: None,
            paid: 0,
            even_at: None,
            learnt_in: 0,
            #[cfg(feature = "ktest")]
            learnt: 0,
            #[cfg(feature = "ktest")]
            learnt_whole: 0,
            room_left: 0,
            until: None,
            tree: TreeCell::new(),
            grants: GrantsCell::new(),
            suspended: Vec::new(),
            ends: Vec::new(),
            walks: Walks::new(),
            settling: false,
            reserved: rhizo_cap::Limits::ZERO,
            admitted: 0,
            held_aside: Vec::new(),
            held_signals: rhizo_cell::signals::Held::new(),
            published: Published::default(),
            #[cfg(any(feature = "ktest", feature = "control"))]
            left_counts: Vec::new(),
        }
    }

    /// Makes [`run`](Self::run) look at its stop condition at least every
    /// `ns`, and never end by itself (`None`: it ends when no cell can run
    /// again).
    pub fn look_every(&mut self, ns: Option<u64>) {
        self.look_every = ns;
    }

    /// In-kernel tests: the boot CPU, idle in a run on several CPUs, waits
    /// until something wakes it, as outside tests. For tests of wake-ups, of
    /// how often idle CPUs look or of the CPU time cells get: in every other test it looks each
    /// [`WATCH_NS`], since a condition that comes true while other CPUs run
    /// every cell wakes nobody.
    #[cfg(feature = "ktest")]
    pub fn wait_unwatched(&mut self) {
        self.unwatched = true;
    }

    /// In-kernel tests, from the stop condition: whether every other CPU
    /// found nothing to run and waits, or is about to.
    #[cfg(feature = "ktest")]
    pub fn others_idle(&self) -> bool {
        let others = (1 << crate::smp::count()) - 2;
        self.others && self.shared.with(|s| s.idle & others == others)
    }

    /// [`wait`], for [`WATCH_NS`] at most unless
    /// [`wait_unwatched`](Self::wait_unwatched). A run that a lost wake-up
    /// would have stopped goes on, so it is counted ([`UNANNOUNCED`]): the
    /// boot CPU has something to do, nothing woke it since it last waited,
    /// nor does in the next millisecond, in which a wake-up on its way comes
    /// and another CPU takes a cell it was about to.
    #[cfg(feature = "ktest")]
    fn watched_wait(&self, wake: Option<u64>) {
        static SEEN: AtomicU64 = AtomicU64::new(0);
        let look = now_ns() + WATCH_NS;
        if !self.others || self.unwatched || wake.is_some_and(|at| at <= look) {
            return wait(wake);
        }
        wait(Some(look));
        let told = || crate::smp::BOOT_WAKES.load(Ordering::Acquire);
        let seen = SEEN.swap(told(), Ordering::Relaxed);
        let left = || told() == seen && self.shared.with(|s| left_to_boot(s, now_ns()));
        let end = now_ns() + 1_000_000;
        while left() {
            if now_ns() >= end {
                UNANNOUNCED.fetch_add(1, Ordering::Relaxed);
                return;
            }
            core::hint::spin_loop();
        }
    }

    /// A host whose cells get no address-space tag: every switch flushes the
    /// TLB, as before tags (the `bench-cell` baseline for `cell.switch_ns`).
    #[cfg(feature = "bench-cell")]
    pub(super) fn new_untagged() -> Self {
        let mut host = Self::new();
        host.untagged = true;
        host
    }

    /// The shared state, when no other CPU runs: once `run` has joined
    /// them, or as the host goes.
    fn state(&mut self) -> &mut Shared {
        self.shared.get_mut()
    }

    /// Runs `f` on the shared state: under its lock while other CPUs run
    /// cells, without it otherwise (nobody else reaches it then, and host
    /// operations between runs cost what they did before change
    /// `host-ops-per-cell`).
    pub(super) fn locked<R>(&mut self, f: impl FnOnce(&mut Shared) -> R) -> R {
        self.locked_with(|s, _| f(s))
    }

    /// [`locked`](Self::locked), with the tree: what finds a stopped cell
    /// ([`Shared::find_mut`]).
    #[inline(always)]
    pub(super) fn locked_with<R>(&mut self, f: impl FnOnce(&mut Shared, &Tree) -> R) -> R {
        let tree = self.tree.get();
        if self.others {
            self.shared.with(|s| f(s, tree))
        } else {
            f(self.shared.get_mut(), tree)
        }
    }

    /// [`locked`](Self::locked) for an operation on a cell, for which the
    /// other CPUs first take over what the boot CPU looked after.
    pub(super) fn working<R>(&mut self, f: impl FnOnce(&mut Shared) -> R) -> R {
        self.working_with(|s, _| f(s))
    }

    /// [`working`](Self::working), with the tree, as
    /// [`locked_with`](Self::locked_with).
    #[inline(always)]
    pub(super) fn working_with<R>(&mut self, f: impl FnOnce(&mut Shared, &Tree) -> R) -> R {
        if self.others && self.looks_after {
            self.hand_over();
        }
        self.locked_with(f)
    }

    /// The boot CPU works for the host until its next look for cells, once
    /// in each stop condition that operates on one: it is no idle CPU to
    /// wake for others meanwhile, and an idle CPU takes over the earliest
    /// deadline, whose timer it may hold or which its last slice left (spec
    /// `multi-core`, "Host operations do not pause other cells"). Cells it
    /// left runnable stay for its next look, as a condition mostly reads one
    /// and is done: given away here, they would change CPU at every pass, and
    /// the next pass would take them back from there.
    #[cold]
    #[inline(never)]
    fn hand_over(&mut self) {
        self.looks_after = false;
        let wake = self.shared.with(|s| {
            s.idle &= !1;
            s.timer.leave(0);
            cover_sleepers(s)
        });
        wake_cpus(wake);
    }

    /// Takes live cell `id` out of the scheduler for a host operation, with
    /// its wake time if it slept. If CPUs run it, only they are interrupted
    /// and give it back, and the host waits for that (design D2 of
    /// `host-ops-per-cell`); it then comes as runnable. `None` if it is not
    /// live: if it ended, even meanwhile on another CPU, its record is then
    /// in [`finished`](Self::finished).
    pub(super) fn take_cell(&mut self, id: u32) -> Option<(Box<Live>, Option<u64>)> {
        self.take(id, Tables::Back)
    }

    /// [`take_cell`](Self::take_cell) for a cell about to end or only moved
    /// to a run queue: parked, it stays so, as neither needs its tables
    /// (`park::release`).
    pub(super) fn take_to_end(&mut self, id: u32) -> Option<(Box<Live>, Option<u64>)> {
        self.take(id, Tables::Leave)
    }

    /// Takes cell `id` if it is filed, and the idle CPUs to wake; `Err`
    /// with the CPUs that run it, 0 if it is not live. Unless `tables` are
    /// left, a parked cell gets its tables back first: `Err(REFUSED)`,
    /// short of memory for them, leaves it parked in its place. `kept`:
    /// notices were kept for it.
    #[inline(always)]
    fn try_take(&mut self, id: u32, tables: Tables, kept: &mut bool) -> (Tried, u32) {
        self.working_with(|s, tree| {
            if tables != Tables::Leave
                && let Some(l) = s.find_mut(Some(tree), id).filter(|l| l.parked.is_some())
            {
                match park::unpark_at_once(l, tables == Tables::Last) {
                    park::Unparked::Refused => return (Err(REFUSED), 0),
                    park::Unparked::Kept => *kept = true,
                    park::Unparked::Back => {}
                }
            }
            let found = match s.closing.take(tree, id) {
                Some(stopped) => Some((stopped, None)),
                None => s.sched.remove(id),
            };
            // This CPU works for the host now, not on the cells it left
            // runnable: an idle CPU takes them.
            let idle = left_by_host(s);
            if let Some(found) = found {
                return (Ok(found), idle);
            }
            let cpus = running_on(s, id);
            if cpus != 0 {
                CLAIM.store(id, Ordering::Relaxed);
            }
            (Err(cpus), idle)
        })
    }

    fn take(&mut self, id: u32, tables: Tables) -> Option<(Box<Live>, Option<u64>)> {
        let mut kept = false;
        let (tried, idle) = self.try_take(id, tables, &mut kept);
        self.taken(id, tried, idle, kept, tables)
    }

    /// [`take`](Self::take) of a cell refused its tables, as there is room
    /// for them; still without, the operation finds no live cell.
    #[cold]
    #[inline(never)]
    fn take_with_room(&mut self, id: u32) -> Option<(Box<Live>, Option<u64>)> {
        let mut kept = false;
        let needs = self.working_with(|s, tree| s.find_mut(Some(tree), id).map(|l| park::needs(l)));
        let tried = park::with_room(needs.unwrap_or_default(), || {
            match self.try_take(id, Tables::Last, &mut kept) {
                (Err(REFUSED), _) => None,
                tried => Some(tried),
            }
        });
        let (tried, idle) = tried.unwrap_or((Err(0), 0));
        self.taken(id, tried, idle, kept, Tables::Last)
    }

    /// The end of [`take`](Self::take): waits for the CPUs that run the cell.
    #[inline(always)]
    fn taken(
        &mut self,
        id: u32,
        running: Tried,
        idle: u32,
        kept: bool,
        tables: Tables,
    ) -> Option<(Box<Live>, Option<u64>)> {
        wake_cpus(idle);
        match running {
            // Notices kept for it while parked come first; a thread they
            // wake runs as soon as it is filed again.
            Ok((mut live, wake)) if kept => {
                let runs = signals::post_kept(&mut live);
                return Some((live, if runs { None } else { wake }));
            }
            Ok(found) => return Some(found),
            Err(0) => {
                self.gather(); // it may have just ended
                return None;
            }
            Err(REFUSED) => return self.take_with_room(id),
            Err(cpus) => wake_cpus(cpus),
        }
        loop {
            core::hint::spin_loop();
            let given = self.locked(|s| {
                let live = s.claimed.take();
                // Back, or ended on its CPU.
                let done = live.is_some() || running_on(s, id) == 0;
                if done {
                    CLAIM.store(0, Ordering::Relaxed);
                }
                done.then_some(live)
            });
            match given {
                // Its CPU was refused its tables.
                Some(Some(live)) if live.parked.is_some() && tables != Tables::Leave => {
                    self.admit(|s| park::file_parked(s, live));
                    return match tables {
                        Tables::Last => None,
                        _ => self.take_with_room(id),
                    };
                }
                Some(Some(live)) => return Some((live, None)),
                Some(None) => {
                    self.gather(); // its record, for `finished`
                    return None;
                }
                None => {}
            }
        }
    }

    /// Runs `f` on live cell `id` where it is (in the scheduler, under the
    /// host's lock: `f` is short and takes no cell lock nor [`SHARING`]),
    /// or, if CPUs run it, once they gave it back ([`take_cell`]). `None`
    /// if it is not live.
    ///
    /// [`take_cell`]: Self::take_cell
    pub(super) fn with_live<R>(&mut self, id: u32, f: impl FnOnce(&mut Live) -> R) -> Option<R> {
        let mut f = Some(f);
        let found = self
            .working_with(|s, tree| (s.find_mut(Some(tree), id)).map(|l| f.take().map(|f| f(l))));
        if let Some(r) = found {
            return r;
        }
        let (mut live, wake) = self.take_cell(id)?;
        let r = f.take().map(|f| f(&mut live));
        self.requeue(live, wake);
        r
    }

    /// Runs `f` on the shared state to put cells in it, then wakes an idle
    /// CPU to take the runnable ones (during a run; none idles between
    /// runs).
    pub(super) fn admit<R>(&mut self, f: impl FnOnce(&mut Shared) -> R) -> R {
        if self.others {
            return self.admit_running(f);
        }
        f(self.shared.get_mut())
    }

    /// [`admit`](Self::admit) while other CPUs run cells. Out of line:
    /// inlined into the spawn paths, it made an AArch64 spawn about 530
    /// instructions slower (`cell.spawn_insns`) through the code generated
    /// around it, not its own.
    #[inline(never)]
    fn admit_running<R>(&mut self, f: impl FnOnce(&mut Shared) -> R) -> R {
        let (r, wake) = self.working(|s| (f(s), left_by_host(s)));
        wake_cpus(wake);
        r
    }

    /// Moves the cells that ended into [`finished`](Self::finished) (other
    /// CPUs may be adding to them), and answers the requests waiting on
    /// cells' kernel endpoints.
    pub(super) fn collect(&mut self) {
        let ended = self.shared.with(|s| core::mem::take(&mut s.ended));
        if !ended.is_empty() {
            self.collect_ended(ended);
        }
        if ASKED.load(Ordering::Relaxed) {
            self.serve_requests();
        }
    }

    /// [`collect`](Self::collect) for a cell that was not there to take: the
    /// records only. What took it may be half way through a change of the
    /// tree, so its end is applied to it, and requests are answered, at the
    /// run loop's next look: after one slice of the boot CPU at most, or as
    /// the run ends.
    #[cold]
    #[inline(never)]
    pub(super) fn gather(&mut self) {
        let ended = self.shared.with(|s| core::mem::take(&mut s.ended));
        if !ended.is_empty() {
            self.record_ended(ended);
            ASKED.store(true, Ordering::Release);
        }
    }

    /// [`collect`](Self::collect) once cells ended: out of line, so the run
    /// loop's look at them stays a test.
    #[inline(never)]
    fn collect_ended(&mut self, ended: Vec<(Finished, u64)>) {
        self.record_ended(ended);
        self.settle();
    }

    fn record_ended(&mut self, ended: Vec<(Finished, u64)>) {
        for (f, _) in &ended {
            self.cell_left(f.id, f.ending);
        }
        self.ends.extend(ended.iter().map(|(f, freed)| End {
            id: f.id,
            freed: *freed,
            cpu_ns: f.cpu_ns,
            aside: f.aside.into(),
        }));
        self.finished.extend(ended.into_iter().map(|(f, _)| f));
    }

    /// A new live cell's record: its tag, nothing flushed yet, `used`
    /// frames counted against its memory quota.
    pub(super) fn new_live(
        &mut self,
        cell: Cell,
        output: bool,
        echo: bool,
        mut fs: Fs,
        used: u64,
    ) -> Box<Live> {
        // Its `/run/rhizo` (design D9 of `add-cell-hierarchy`): in the
        // files every cell shares already, so made here only for files of
        // its own.
        rhizo_files(&mut fs);
        // Changed only when they differ: setting them copies shared tables.
        let limits = (cell.quota.files() as usize, cell.quota.sockets as usize);
        if fs.limits() != limits {
            fs.set_limits(limits.0, limits.1);
        }
        let tag = self.new_tag();
        let frames = Meter::new(used, cell.quota.frames());
        live_of(cell, tag, output, echo, CellFiles::One(fs), frames)
    }

    /// The tag of a new live cell, 0 if there is none for it.
    #[inline(always)]
    pub(super) fn new_tag(&self) -> u16 {
        let tag = if self.untagged {
            None
        } else {
            TAGS.with(TagPool::alloc)
        };
        if tag.is_none() {
            prof::add(Count::Untagged, 1);
        }
        tag.unwrap_or(0)
    }

    /// Creates a cell from the static executable `image` with `argv` and
    /// makes it runnable. Its output goes to the console when `echo` is set
    /// and is kept in [`Finished::output`] when `capture` is set. The image
    /// is loaded once and kept: later spawns of it copy that space (design
    /// D1 of `add-image-cache`).
    pub fn spawn(
        &mut self,
        image: &'static [u8],
        argv: &[&[u8]],
        capture: bool,
        echo: bool,
    ) -> Result<u32, ElfError> {
        self.spawn_with_files(image, argv, no_files(), capture, echo)
    }

    /// [`spawn`](Self::spawn) with `files` as the cell's file system (spec
    /// `files`, initial files).
    pub fn spawn_with_files(
        &mut self,
        image: &'static [u8],
        argv: &[&[u8]],
        files: Fs,
        capture: bool,
        echo: bool,
    ) -> Result<u32, ElfError> {
        self.spawn_with_env(image, argv, &[], files, capture, echo)
    }

    /// [`spawn_with_files`](Self::spawn_with_files) with `envp` as the
    /// cell's environment.
    pub fn spawn_with_env(
        &mut self,
        image: &'static [u8],
        argv: &[&[u8]],
        envp: &[&[u8]],
        files: Fs,
        capture: bool,
        echo: bool,
    ) -> Result<u32, ElfError> {
        let _p = cost::scope(Part::Spawn);
        let id = new_id().ok_or(ElfError::OutOfMemory)?;
        let random = start_random();
        let kernel = user::cell_kernel_half();
        let kernel_half = user::CELL_ROOT_HAS_KERNEL_HALF.then_some(&kernel);
        let parsed = Image::parse(image, user::MACHINE)?;
        let used = Meter::new(0, u64::MAX);
        let cell = rhizo_cell::start::<Format>(
            id,
            &parsed,
            user::MACHINE,
            image_space(image, &parsed, &used)?,
            kernel_half,
            &mut DirectMap,
            &mut cell_frames(&used),
            argv,
            envp,
            random,
        )?;
        let mut live = self.new_live(cell, capture, echo, files, used.used());
        live.fs.sole_mut().count_what_it_writes();
        if !self.enter_root(&mut live.cell) {
            Self::discard(&live);
            return Err(ElfError::OutOfMemory);
        }
        self.admit(|s| s.sched.place(live));
        Ok(id)
    }

    /// Creates a cell running the executable at `path` in `files`, its
    /// file system, with `argv` and `envp` (spec `cells`, dynamically
    /// linked executables): the executable and its interpreter are mapped
    /// from the files' pages, which every cell mapping the same bytes shares
    /// (design D1 of `add-dynamic-linking`). Output as for
    /// [`spawn`](Self::spawn).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn spawn_file(
        &mut self,
        mut files: Fs,
        path: &[u8],
        argv: &[&[u8]],
        envp: &[&[u8]],
        capture: bool,
        echo: bool,
    ) -> Result<u32, ExecError> {
        let id = new_id().ok_or(ElfError::OutOfMemory)?;
        let random = start_random();
        let kernel = user::cell_kernel_half();
        let kernel_half = user::CELL_ROOT_HAS_KERNEL_HALF.then_some(&kernel);
        let used = Meter::new(0, u64::MAX);
        let cell = rhizo_abi::exec::<Format, _, _>(
            id,
            user::MACHINE,
            &files,
            path,
            kernel_half,
            &mut DirectMap,
            &mut NewSpace,
            &mut cell_frames(&used),
            &mut KernelPages,
            argv,
            envp,
            random,
        )?;
        files.set_program(path);
        self.admit_file(cell, files, used.used(), capture, echo)
    }

    /// Makes `cell`, just built with `files` and `used` frames, runnable.
    pub(super) fn admit_file(
        &mut self,
        cell: Cell,
        files: Fs,
        used: u64,
        capture: bool,
        echo: bool,
    ) -> Result<u32, ExecError> {
        let id = cell.id;
        let mut live = self.new_live(cell, capture, echo, files, used);
        live.fs.sole_mut().count_what_it_writes();
        if !self.enter_root(&mut live.cell) {
            Self::discard(&live);
            return Err(ElfError::OutOfMemory.into());
        }
        self.admit(|s| s.sched.place(live));
        Ok(id)
    }

    /// Runs one scheduling step on this CPU alone: the cell that has waited
    /// longest for one slice (until it ends, yields, sleeps or is
    /// preempted), or, if every cell sleeps, a wait for the first to wake.
    /// Returns `false` when no cell is left.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn step(&mut self) -> bool {
        self.lend();
        #[cfg(feature = "ktest")]
        sched::RUNNING.store(&raw const self.shared as u64, Ordering::Release);
        self.poll_wire(now_ns());
        match take(&self.shared, 0, true) {
            Take::Run(live, now) => run_slice(&self.shared, 0, live, now, false),
            Take::Join(gang, nudged) => join_gang(&self.shared, 0, gang, nudged),
            Take::Wait(wake) => {
                self.wait_or_poll(wake, false);
            }
            Take::Done => {
                self.wait_or_poll(None, true);
            }
            Take::Stop | Take::Look => {}
        }
        #[cfg(feature = "ktest")]
        sched::RUNNING.store(0, Ordering::Release);
        self.collect();
        self.live() > 0
    }

    /// The `words` 8-byte words of live cell `id`'s memory at `addr`, to read
    /// while the cell runs (in-kernel tests and benchmarks that watch a cell
    /// without stopping it, change `host-ops-per-cell`). `None` unless they
    /// are aligned, in one page, and mapped writable (the cell's own frame,
    /// which it keeps until it ends, is forked or is suspended).
    #[cfg(any(feature = "ktest", feature = "bench-cell"))]
    pub fn watch(&mut self, id: u32, addr: u64, words: usize) -> Option<Watched> {
        let fits = addr.is_multiple_of(8) && addr % FRAME_SIZE + 8 * words as u64 <= FRAME_SIZE;
        let at = self
            .with_live(id, |live| {
                park::unpark_to_look(live).then_some(())?;
                PageTable::<Format>::from_root(live.cell.root).translate(&DirectMap, addr)
            })
            .flatten()?;
        (fits && at.flags.is_writable()).then(|| Watched(DirectMap::virt(at.phys), words))
    }

    /// [`run`](Self::run) until monotonic time `at` at the latest: the boot
    /// CPU's waits end by then, whatever the cells wait for and whichever
    /// CPU's timer holds their deadlines (design D1 of
    /// `fix-lost-wakeup-smp`).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    ///
    /// `stop` may operate on cells, as with `run`, and may bring the boot
    /// CPU's next wait forward with [`ask_by`](Self::ask_by): a host
    /// operation due before `at` then runs on time on several CPUs too.
    pub fn run_until(&mut self, at: u64, mut stop: impl FnMut(&mut Self) -> bool) {
        self.run(|h| {
            h.until = Some(at); // `stop` may bring it forward
            now_ns() >= at || stop(h)
        });
        self.until = None;
    }

    /// From the stop condition of [`run_until`](Self::run_until): the boot
    /// CPU asks it again by monotonic time `at` at the latest, even with
    /// nothing to run (change `host-ops-per-cell`, its server workload's
    /// operations). Holds until the condition is next asked.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by benchmarks")
    )]
    pub fn ask_by(&mut self, at: u64) {
        self.until = Some(self.until.map_or(at, |until| until.min(at)));
    }

    /// Runs cells on every CPU until none is left that can ever run or
    /// `stop` holds (checked on this CPU whenever it gives up a cell or a
    /// cell ends), then waits for the other CPUs to give back theirs.
    /// `stop` may operate on cells (suspend, resume, fork, kill...): the
    /// other CPUs go on running theirs meanwhile (design D1 of
    /// `host-ops-per-cell`). It must not work long before its first operation
    /// on a cell: until then this CPU may be the only one that looks after a
    /// sleeping cell.
    pub fn run(&mut self, mut stop: impl FnMut(&mut Self) -> bool) {
        if stop(self) {
            return;
        }
        self.lend();
        #[cfg(feature = "ktest")]
        sched::RUNNING.store(&raw const self.shared as u64, Ordering::Release);
        let cpus = crate::smp::count();
        if cpus > 1 {
            let shared = &self.shared as *const Global<Shared> as u64;
            for cpu in 1..cpus {
                crate::smp::post(cpu, run_cpu, shared);
            }
            self.others = true;
        }
        loop {
            self.poll_wire(now_ns());
            match take(&self.shared, 0, false) {
                Take::Run(live, now) => run_slice(&self.shared, 0, live, now, cpus > 1),
                Take::Join(gang, nudged) => join_gang(&self.shared, 0, gang, nudged),
                Take::Wait(wake) => {
                    self.wait_or_poll(wake, false);
                }
                Take::Look => {}
                Take::Done => {
                    if !self.wait_or_poll(None, true) {
                        break;
                    }
                }
                Take::Stop => break,
            }
            self.collect();
            self.looks_after = cpus > 1;
            let over = stop(self);
            self.looks_after = false; // it looks next, or the run ends
            if over {
                break;
            }
        }
        if cpus > 1 {
            self.shared.with(|s| s.stopping = true);
            for cpu in 1..cpus {
                crate::smp::wake(cpu);
            }
            for cpu in 1..cpus {
                crate::smp::join(cpu);
            }
            self.others = false;
            crate::heap::reclaim_tables(); // the other CPUs can flush now
            let state = self.state();
            state.stopping = false;
            state.idle = 0;
            state.look = false;
            state.timer = IdleTimer::new();
            debug_assert!(state.gangs.is_empty(), "every CPU left every cell");
            debug_assert!(state.claimed.is_none(), "the host took what it claimed");
        }
        #[cfg(feature = "ktest")]
        sched::RUNNING.store(0, Ordering::Release);
        // Between runs every live cell is in the scheduler, or stopped, its
        // wake-ups with it: a cell nudged after it ended is forgotten.
        let state = self.state();
        if !state.nudged.is_empty() {
            let sched = &mut state.sched;
            state.nudged.retain(|&id| sched.find(id).is_some());
        }
        self.collect();
    }

    /// The boot CPU has nothing to run: cells waiting on descriptors may wait
    /// for the network card, so it polls the card now (a cell may just have
    /// opened a connection) and, if that changed nothing, waits until `wake`
    /// or until the card wants polling (design D4 of `add-virtio-net`). While
    /// the disk is busy it polls that too, whatever the cells wait for, and
    /// lets the run look at its stop condition after the last answer (design
    /// D3 of `add-volumes`). A step of the marking of zero pages takes the
    /// place of a wait (design D2 of `mark-zero-pages`).
    /// Without `wake` it waits for a wake-up, unless `done` (no deadline
    /// anywhere) and no CPU runs a cell; in a run with a time limit, never
    /// past it. Returns `false` when nothing can ever wake a cell.
    fn wait_or_poll(&mut self, wake: Option<u64>, done: bool) -> bool {
        let now = now_ns();
        let waiting = self.shared.with(|s| s.sched.waiting()) > 0;
        let mut wake = match (wake, self.look_every) {
            (Some(w), Some(every)) => Some(w.min(now.saturating_add(every))),
            (w, every) => w.or(every.map(|e| now.saturating_add(e))),
        };
        let disk = crate::disk::busy_before_waiting();
        if disk || waiting && self.wire_delay.is_some() {
            self.wire_due = 0;
            self.poll_wire(now);
            if WOKEN.load(Ordering::Acquire) {
                return true; // the next take wakes them
            }
            if disk && !crate::disk::busy() {
                return true; // the last answer came: the run may be over
            }
            if let Some(delay) = self.wire_delay.filter(|&d| d != u64::MAX) {
                let soon = now.saturating_add(delay.max(1));
                wake = Some(wake.map_or(soon, |w| w.min(soon)));
            }
        }
        if !self.unmarked.is_empty() {
            // Only while no cell waits for a CPU, whichever may run it.
            if !self.shared.with(|s| s.sched.has_runnable()) {
                self.mark_zeros();
                return true; // cells and the run's stop condition first
            }
            let soon = now.saturating_add(rhizo_sched::SLICE_NS);
            wake = Some(wake.map_or(soon, |w| w.min(soon)));
        }
        // An add waiting for its approver is refused at its deadline.
        if let Some(due) = self.approvals_due() {
            wake = Some(wake.map_or(due, |w| w.min(due)));
        }
        // Shares an end found no memory for.
        if let Some((due, _)) = self.late {
            wake = Some(wake.map_or(due, |w| w.min(due)));
        }
        if let Some(due) = super::handles::input_due() {
            wake = Some(wake.map_or(due, |w| w.min(due)));
        }
        // Never past the run's time limit: another CPU's timer may hold the
        // cells' deadline, and nothing else may wake this CPU.
        #[cfg(feature = "ktest")]
        let wait = |wake| self.watched_wait(wake);
        match wake {
            Some(at) => {
                wait(Some(self.until.map_or(at, |until| at.min(until))));
                true
            }
            None if !done || self.shared.with(|s| s.running) > 0 => {
                wait(self.until);
                true
            }
            None => false,
        }
    }

    /// Ends `live`, taken out of the scheduler, and keeps what remains of
    /// it.
    pub(super) fn end(&mut self, live: Box<Live>, ending: Ending) {
        let _counted = self.locked(|s| {
            s.nudged.remove(&live.cell.id);
            s.sched.uncount(live.cell.id)
        });
        #[cfg(any(feature = "ktest", feature = "control"))]
        if ending == Ending::Suspended
            && let Some(count) = _counted
        {
            self.keep_count(live.cell.id, count);
        }
        // What ends with another cell is paid for with that one's end.
        let apart = ending != Ending::Suspended
            && !self.settling
            && !self.walks.in_part
            && self.payer(live.cell.id) != Actor::Host;
        let from = apart.then(now_ns);
        let finished = end(live, ending);
        let freed = from.map_or(0, |from| now_ns() - from);
        self.paid += freed;
        self.ended(&finished, freed);
        self.finished.push(finished);
        self.settle();
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.settling = true; // every cell ends: nothing to cascade
        let Shared { closing, sched, .. } = self.state();
        closing.empty_into(sched);
        while let Some(live) = self.state().sched.pop() {
            self.end(live, Ending::Killed);
        }
        while let Some((template, ..)) = self.templates.first() {
            let id = template.id;
            self.drop_template(id);
        }
        self.lent_no_more();
        *self.tree.get_mut() = rhizo_cap::Tree::new();
        self.refresh_reserved();
        self.held_aside.clear();
        for end in self.ends.drain(..).chain(self.walks.drain()) {
            shut_channels(&[end.id]);
            memory::RESERVE.release(end.aside);
        }
        self.drop_held();
    }
}

/// The record of the new live cell `cell`: its `tag`, nothing flushed yet, its
/// files and its meter.
#[inline(always)]
pub(super) fn live_of(
    cell: Cell,
    tag: u16,
    output: bool,
    echo: bool,
    fs: CellFiles,
    frames: Meter,
) -> Box<Live> {
    Box::new(Live {
        cell,
        tag,
        clean: 0,
        cpus: 0,
        shares: false,
        shares_public: false,
        abi: Abi::new(user::ABI),
        output: output.then(Captured::default),
        echo,
        rare: Rare::default(),
        demand: OnDemand::default(),
        frames,
        fs,
        deadlines: Vec::new(),
        io_woken: false,
        host_wake: false,
        ready: Ready::default(),
        last: 0,
        peak: 1,
        hold: false,
        parked: None,
        tries_at: Default::default(),
        short: None,
    })
}
