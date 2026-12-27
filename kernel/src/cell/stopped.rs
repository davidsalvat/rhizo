//! Cells stopped by walks over a subtree (design D3 of `tree-in-parts`):
//! once a walk marked its top, no CPU takes a cell of the subtree to run
//! it. The pick files it in the walk's table instead, where wake-ups and
//! host operations find it, until the walk takes it or puts it back.

use super::*;
use rhizo_cap::walk::{Act, Kind, Walk};
use rhizo_cap::{Error as TreeError, HOST, Tree};
use rhizo_sched::Stopped;

/// Most cells one look for a cell to run files as stopped: each takes a
/// look up the tree under the host's lock, which goes in between.
const STOPS: usize = 16;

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

/// A walk that stops the cells below its top, and those it stopped.
#[derive(Debug)]
struct Stops {
    /// The domain of the top, which stays there until the walk ends.
    domain: u32,
    top: u32,
    /// Cells still stop: not once the walk puts them back.
    marked: bool,
    table: Stopped<Box<Live>>,
}

/// The open walks that stop cells, sorted by domain, then top: disjoint
/// subtrees, so a cell has one table at most.
#[derive(Debug)]
pub(super) struct Closing(Vec<Stops>);

impl Closing {
    pub(super) const fn new() -> Self {
        Self(Vec::new())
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
        let below = |d| self.0.partition_point(|w| w.domain < d);
        below(domain)..below(domain.saturating_add(1))
    }

    /// The walk whose subtree holds cell `id`: at most `DEPTH_MAX` looks up
    /// the tree, however many walks are open.
    #[cold]
    #[inline(never)]
    fn over(&self, tree: &Tree, id: u32) -> Option<usize> {
        let of = self.of(tree.domain(id)?);
        let walks = &self.0[of.clone()];
        let mut at = id;
        while !walks.is_empty() && at != HOST {
            if let Ok(i) = walks.binary_search_by_key(&at, |w| w.top) {
                return Some(of.start + i);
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
        let at = self.over(tree, id)?;
        self.0[at].table.find_mut(id)
    }

    /// Takes stopped cell `id` out. Its place stays its own: back in a run
    /// queue, the pick files it there again.
    #[inline(always)]
    pub(super) fn take(&mut self, tree: &Tree, id: u32) -> Option<Box<Live>> {
        if self.is_empty() {
            return None;
        }
        let at = self.over(tree, id)?;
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
        let over = NET.with(|_| self.over(lent_tree()?, id));
        over.filter(|&at| self.0[at].marked)
    }

    /// The host goes: every stopped cell joins `sched`, no walk is open.
    pub(super) fn empty_into(&mut self, sched: &mut Sched) {
        for mut w in self.0.drain(..) {
            w.table.put_back(0, usize::MAX, |live| {
                sched.place(live);
            });
        }
    }
}

/// Files `live`, about to run, in the table of the walk that stops it;
/// gives it back if none does.
pub(super) fn stop(s: &mut Shared, mut live: Box<Live>) -> Option<Box<Live>> {
    let id = live.cell.id;
    // Other domains' cells pay a search, no lock.
    if s.closing.of(live.cell.domain).is_empty() {
        return Some(live);
    }
    let Some(at) = s.closing.stopping(id) else {
        return Some(live);
    };
    // What woke it as it was queued: later wake-ups find it in the table.
    nudge(s, &mut live);
    s.closing.0[at].table.file(id, live).err()
}

/// `next`, taken to run, or the first after it that no walk stops: `Err`
/// once [`STOPS`] were filed, to look again.
#[cold]
#[inline(never)]
pub(super) fn unstopped(
    s: &mut Shared,
    mut next: Option<Box<Live>>,
    pick: impl Fn(&mut Shared) -> Option<Box<Live>>,
) -> Result<Option<Box<Live>>, ()> {
    for left in (0..STOPS).rev() {
        let Some(live) = next else {
            return Ok(None);
        };
        if let Some(live) = stop(s, live) {
            return Ok(Some(live));
        }
        if left == 0 {
            break;
        }
        next = pick(s);
    }
    Err(())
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
        let domain = tree.domain(top).ok_or(TreeError::NotFound)?;
        let below = |s: &mut Shared| s.closing.0.iter().any(|w| tree.is_ancestor(top, w.top));
        if tree.closing_top(top).is_some() || shared.with(below) {
            return Err(TreeError::Closing);
        }
        self.tree_mut(|t| t.seal(top))?;
        let marked = self.mark(domain, top);
        if marked.is_err() {
            self.tree_mut(|t| t.clear(top)).expect("just sealed");
        }
        marked
    }

    fn mark(&mut self, domain: u32, top: u32) -> Result<(), TreeError> {
        let tree = self.tree.get();
        let mut walk = Walk::new(tree, top, Kind::Suspend).ok_or(TreeError::NotFound)?;
        let mut room = 0;
        while let Some(act) = walk.next(tree) {
            room += usize::from(matches!(act, Act::Suspend(_)));
        }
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
        self.locked(|s| {
            let at = (s.closing.0).partition_point(|w| (w.domain, w.top) < (domain, top));
            let stops = Stops {
                domain,
                top,
                marked: true,
                table,
            };
            s.closing.0.insert(at, stops);
        });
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
        let gone = self.locked(|s| find(s).map(|at| s.closing.0.remove(at)));
        debug_assert!(gone.is_none_or(|w| w.table.is_empty()), "a cell left");
        self.tree_mut(|t| t.clear(top)).expect("its own seal");
    }

    /// How many cells are stopped now, and how many tables hold them.
    #[cfg(feature = "ktest")]
    pub fn cells_stopped(&mut self) -> (usize, usize) {
        self.locked(|s| (s.closing.len(), s.closing.0.len()))
    }
}
