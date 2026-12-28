//! Cells stopped by walks over a subtree (design D3 of `tree-in-parts`):
//! once a walk marked its top, no CPU takes a cell of the subtree to run
//! it. The pick files it in the walk's table instead, where wake-ups and
//! host operations find it, until the walk takes it or puts it back.

use super::*;
use rhizo_cap::walk::{Act, Kind, Walk};
use rhizo_cap::{Error as TreeError, HOST, Node, Tree};
use rhizo_sched::Stopped;

/// Most places a walk's end looks at in one hold of the host's lock; few in
/// the in-kernel tests, so that small ends have several parts.
#[cfg_attr(
    not(feature = "ktest"),
    allow(
        dead_code,
        reason = "walks in parts come with task 3.1 of `tree-in-parts`"
    )
)]
const PUTS: usize = if cfg!(feature = "ktest") { 8 } else { 512 };

/// How many tables to refuse, as without memory (in-kernel tests).
#[cfg(feature = "ktest")]
pub static REFUSED_TABLES: AtomicU32 = AtomicU32::new(0);

/// The cell each CPU was told to leave as a walk marked its subtree (0:
/// none): written under the host's lock, under which a CPU also takes or
/// joins a cell, so none enters it untold. A CPU that left it by a system
/// call first keeps the word: that cell's next slice there is a short one.
static LEAVE: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];

/// Whether `cpu`, interrupted in cell `id`, leaves it now, its slice cut:
/// told once.
#[inline(always)]
pub(super) fn told_to_leave(cpu: usize, id: u32) -> bool {
    let told = LEAVE[cpu].load(Ordering::Relaxed) == id;
    if told {
        LEAVE[cpu].store(0, Ordering::Relaxed);
    }
    told
}

/// A walk that stops the cells below its top, and those it stopped.
#[derive(Debug)]
pub(super) struct Stops {
    /// The domain of the top, which stays there until the walk ends.
    domain: u32,
    top: u32,
    /// Cells still stop: not once the walk puts them back.
    marked: bool,
    /// Every cell of the walk was acted on: the table stays for those of
    /// the tops it promoted.
    done: bool,
    /// The tops promoted out of its subtree whose own walk is not over:
    /// their cells stop here too. Until that walk comes to them, the cells'
    /// own records ([`Live`]'s) name the domain they left.
    pub(super) promoted: usize,
    table: Stopped<Box<Live>>,
}

/// The open walks that stop cells, sorted by domain, then top: disjoint
/// subtrees, so a cell has one table at most. And how many of them promoted
/// tops.
#[derive(Debug)]
pub(super) struct Closing(Vec<Stops>, usize);

impl Closing {
    pub(super) const fn new() -> Self {
        Self(Vec::new(), 0)
    }

    #[inline(always)]
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many cells are stopped.
    pub(super) fn len(&self) -> usize {
        self.0.iter().map(|w| w.table.len()).sum()
    }

    /// The walks open in `domain`.
    fn of(&self, domain: u32) -> core::ops::Range<usize> {
        self.0.partition_point(|w| w.domain < domain)
            ..self.0.partition_point(|w| w.domain <= domain)
    }

    /// The walk in whose table cell `id` stops, and the top above it, the
    /// walk's or one promoted out of its subtree: at most `DEPTH_MAX` looks
    /// up the tree, however many walks are open.
    #[cold]
    #[inline(never)]
    fn over(&self, tree: &Tree, id: u32) -> Option<(usize, u32)> {
        let of = self.of(tree.domain(id)?);
        let walks = &self.0[of.clone()];
        let mut at = id;
        while (!walks.is_empty() || self.1 != 0) && at != HOST {
            if let Ok(i) = walks.binary_search_by_key(&at, |w| w.top) {
                return Some((of.start + i, at));
            }
            if self.1 != 0
                && let Some(from) = tree.promoted_from(at)
            {
                return Some((self.0.iter().position(|w| w.top == from)?, at));
            }
            at = tree.get(at)?.parent();
        }
        None
    }

    /// Stopped cell `id`, where it lies.
    #[inline(always)]
    pub(super) fn find_mut(&mut self, tree: &Tree, id: u32) -> Option<&mut Box<Live>> {
        if self.is_empty() {
            return None;
        }
        let (at, _) = self.over(tree, id)?;
        self.0[at].table.find_mut(id)
    }

    /// Takes stopped cell `id` out. Its place stays its own: back in a run
    /// queue, the pick files it there again.
    #[inline(always)]
    pub(super) fn take(&mut self, tree: &Tree, id: u32) -> Option<Box<Live>> {
        if self.is_empty() {
            return None;
        }
        let (at, _) = self.over(tree, id)?;
        self.0[at].table.take(id)
    }

    /// Whether cell `id` may not run.
    #[inline(always)]
    pub(super) fn stops(&self, id: u32) -> bool {
        !self.is_empty() && self.stopping(id).is_some()
    }

    /// The marked walk over cell `id`, which a CPU is about to run: it reads
    /// the tree lent for the run under the sockets' lock, after the host's,
    /// as [`wake_all`] takes them.
    #[cold]
    #[inline(never)]
    fn stopping(&self, id: u32) -> Option<usize> {
        NET.with(|_| {
            let tree = lent_tree()?;
            let (at, top) = self.over(tree, id)?;
            let stops = self.0[at].marked && tree.get(top).is_some_and(Node::is_closing);
            stops.then_some(at)
        })
    }

    /// The host goes: every stopped cell joins `sched`, no walk is open.
    pub(super) fn empty_into(&mut self, sched: &mut Sched) {
        self.1 = 0;
        for mut w in self.0.drain(..) {
            w.table.put_back(0, usize::MAX, |live| {
                sched.place(live);
            });
        }
    }
}

/// Files `live`, about to run, in the table of the walk that stops it;
/// gives it back if none does.
#[cold]
#[inline(never)]
pub(super) fn stop(s: &mut Shared, mut live: Box<Live>) -> Option<Box<Live>> {
    let id = live.cell.id;
    // Other domains' cells pay a search, no lock. Below a promoted top only
    // the tree knows a cell's domain (design D3 of `tree-in-parts`).
    if s.closing.1 == 0 && s.closing.of(live.cell.domain).is_empty() {
        return Some(live);
    }
    let Some(at) = s.closing.stopping(id) else {
        return Some(live);
    };
    // What woke it as it was queued: later wake-ups find it in the table.
    nudge(s, &mut live);
    s.closing.0[at].table.file(id, live).err()
}

#[cfg_attr(
    not(feature = "ktest"),
    allow(
        dead_code,
        reason = "walks in parts come with task 3.1 of `tree-in-parts`"
    )
)]
impl Host {
    /// Stops the cells of `top`'s subtree (design D3 of `tree-in-parts`):
    /// seals it, counts its cells, reserves their table and marks it. A cell
    /// a CPU runs goes on until that CPU gives it back. `Closing` if a walk
    /// is open at, above or below `top`; `NoMemory` without memory for the
    /// table; both change nothing.
    pub fn stop_tree(&mut self, top: u32) -> Result<(), TreeError> {
        let (tree, shared) = (self.tree.get(), &self.shared);
        let below = |s: &mut Shared| s.closing.0.iter().any(|w| tree.is_ancestor(top, w.top));
        if tree.closing_top(top).is_some() || shared.with(below) {
            return Err(TreeError::Closing);
        }
        self.tree_mut(|t| t.seal(top))?;
        let marked = self.count(top).and_then(|room| self.mark(top, room));
        if marked.is_err() {
            self.tree_mut(|t| t.clear(top)).expect("just sealed");
        }
        marked
    }

    /// The live cells of `top`'s subtree.
    pub(super) fn count(&self, top: u32) -> Result<usize, TreeError> {
        let tree = self.tree.get();
        let mut walk = Walk::new(tree, top, Kind::Suspend).ok_or(TreeError::NotFound)?;
        let mut room = 0;
        while let Some(act) = walk.next(tree) {
            room += usize::from(matches!(act, Act::Suspend(_)));
        }
        Ok(room)
    }

    /// Marks sealed `top`: its cells, `room` live ones at most, stop.
    /// `NoMemory` for their table changes nothing.
    pub(super) fn mark(&mut self, top: u32, room: usize) -> Result<(), TreeError> {
        #[cfg(feature = "ktest")]
        if REFUSED_TABLES
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(TreeError::NoMemory);
        }
        let domain = self.tree.get().domain(top).ok_or(TreeError::NotFound)?;
        let bytes = Stopped::<Box<Live>>::bytes(room) + size_of::<Stops>();
        if !cells_may_take(bytes as u64) {
            return Err(TreeError::NoMemory);
        }
        let mut mix = [0; 8];
        RANDOM.with(|g| g.fill(&mut mix));
        let table = Stopped::reserve(room, u64::from_le_bytes(mix)).ok_or(TreeError::NoMemory)?;
        self.locked(|s| s.closing.0.try_reserve(1))
            .map_err(|_| TreeError::NoMemory)?;
        self.tree_mut(|t| t.mark(top)).expect("sealed");
        let running = self.locked_with(|s, tree| {
            let at = (s.closing.0).partition_point(|w| (w.domain, w.top) < (domain, top));
            let stops = Stops {
                domain,
                top,
                marked: true,
                done: false,
                promoted: 0,
                table,
            };
            s.closing.0.insert(at, stops);
            // What runs there leaves at its next interrupt: now.
            let under = |&cpu: &usize| {
                let over = s.closing.over(tree, s.on_cpu[cpu]);
                over.is_some_and(|(w, _)| w == at)
            };
            (0..MAX_CPUS).filter(under).fold(0, |mask, cpu| {
                LEAVE[cpu].store(s.on_cpu[cpu], Ordering::Relaxed);
                mask | 1 << cpu
            })
        });
        wake_cpus(running);
        Ok(())
    }

    /// Lets the cells below `top` run again ([`stop_tree`](Self::stop_tree)):
    /// clears the mark first, so that none stops again, then puts back those
    /// stopped, by parts, and frees their table.
    pub fn let_go_on(&mut self, top: u32) {
        let find = move |s: &Shared| s.closing.0.iter().position(|w| w.top == top);
        let Some(()) = self.locked(|s| find(s).map(|at| s.closing.0[at].marked = false)) else {
            return;
        };
        let mut from = Some(0);
        while let Some(at) = from {
            // Each has its room in the queues: it counted as live.
            from = self.admit(|s| {
                let w = find(s)?;
                let sched = &mut s.sched;
                (s.closing.0[w].table).put_back(at, PUTS, |live| {
                    sched.place(live);
                })
            });
        }
        self.free_stopped(top);
        self.tree_mut(|t| t.clear(top)).expect("its own seal");
        self.ask_again();
    }

    /// The walk that marked `top`, if one did, has acted on every cell: its
    /// table, empty, is freed, or once the last top it promoted needs it no
    /// more.
    pub(super) fn free_stopped(&mut self, top: u32) {
        self.promoted_out(top, |w| {
            w.done = true;
            w.promoted
        });
    }

    /// Sets how many promoted tops' cells stop in the table of `top`'s
    /// walk, if it has one. From the first on every pick looks for its
    /// cell's top, so it is set before the tree promotes them (design D2 of
    /// `tree-in-parts`).
    pub(super) fn promoted_out(&mut self, top: u32, set: impl FnOnce(&mut Stops) -> usize) {
        let gone = self.locked(|s| {
            let at = s.closing.0.iter().position(|w| w.top == top)?;
            let w = &mut s.closing.0[at];
            let was = w.promoted;
            w.promoted = set(w);
            s.closing.1 += usize::from(w.promoted != 0);
            s.closing.1 -= usize::from(was != 0);
            (w.done && w.promoted == 0).then(|| s.closing.0.remove(at))
        });
        debug_assert!(gone.is_none_or(|w| w.table.is_empty()), "a cell left");
    }

    /// Cell `id`, whose mark was cleared, runs again if it had stopped.
    pub(super) fn put_back(&mut self, id: u32) {
        let idle = self.working_with(|s, tree| {
            if let Some(live) = s.closing.take(tree, id) {
                s.sched.place(live);
            }
            left_by_host(s)
        });
        wake_cpus(idle);
    }

    /// Whether a cell ended on a CPU and the host has not looked yet.
    #[cfg(feature = "ktest")]
    pub fn ends_unseen(&self) -> bool {
        self.shared.with(|s| !s.ended.is_empty())
    }

    /// The CPUs that run cell `id`.
    #[cfg(feature = "ktest")]
    pub fn cpus_on(&self, id: u32) -> u32 {
        self.shared.with(|s| running_on(s, id).count_ones())
    }

    /// How many cells are stopped now, and how many tables hold them.
    #[cfg(feature = "ktest")]
    pub fn cells_stopped(&mut self) -> (usize, usize) {
        self.locked(|s| (s.closing.len(), s.closing.0.len()))
    }
}
