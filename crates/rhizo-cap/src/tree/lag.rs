//! What a promotion by a walk leaves to the walk that goes on over each
//! promoted subtree (design D2 of `tree-in-parts`): the depth, domain,
//! number and cap of every cell below a promoted top, applied one cell at
//! a time and read meanwhile through [`Tree::standing`] alone.

use super::{DONE, HOST, LAG, Node, Policy, Tree};
use crate::Error;

/// The bookkeeping a promoted subtree waits for, kept beside its top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Lag {
    /// The promoted top, sealed and marked.
    pub(super) top: u32,
    /// The cell that ended, which promoted it.
    pub(super) from: u32,
    /// How many levels its cells moved up (at least one).
    pub(super) shift: u8,
    /// Its new domain and the next number to give there (one for each cell
    /// left is reserved), when it became a root; `None` under a capped
    /// ancestor, where the cells keep their domain and numbers.
    pub(super) joins: Option<(u32, u32)>,
    /// The cap of every cell below: the smaller of its own and this.
    pub(super) cap: u32,
    /// How many cells below the top the walk has not applied yet.
    pub(super) left: u32,
}

/// What a cell's place in the tree gives it, as [`Tree::standing`] reads
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing {
    /// Its depth below the host: 1 for a root.
    pub depth: u8,
    /// Its domain's identifier, the tenant it belongs to: never 0, unique
    /// among the domains that ever lived while the kernel's fresh
    /// identifiers are (see [`Tree::add_root`]), and unchanged while the
    /// domain lives.
    pub domain: u32,
    /// Its number inside its domain, what `getpid` returns: 1 for a root
    /// made as one, then in the order cells join the domain. `None` while
    /// a promotion has moved it to a new domain and not numbered it there
    /// yet (design D2 of `tree-in-parts`): nobody finds it by a number
    /// then.
    pub pid: Option<u32>,
    /// The CPU cap of its subtree.
    pub cpu_max: u32,
}

impl Tree {
    /// Where cell `n` of this tree stands: the one reader of its depth,
    /// domain, number and cap, right also while its promotion lags.
    #[inline]
    pub fn standing(&self, n: &Node) -> Standing {
        match self.waits_for(n) {
            None => Standing {
                depth: n.depth,
                domain: n.domain,
                pid: Some(n.pid),
                cpu_max: n.policy.cpu_max,
            },
            Some(l) => Standing {
                depth: n.depth - l.shift,
                domain: l.joins.map_or(n.domain, |(domain, _)| domain),
                pid: l.joins.is_none().then_some(n.pid),
                cpu_max: n.policy.cpu_max.min(l.cap),
            },
        }
    }

    /// The domain of cell `id`.
    pub fn domain(&self, id: u32) -> Option<u32> {
        match self.lags.is_empty() {
            true => self.get(id).map(|n| n.domain),
            false => self.standing_of(id).map(|s| s.domain),
        }
    }

    /// The number of cell `id` in its domain ([`Standing::pid`]).
    pub fn pid(&self, id: u32) -> Option<u32> {
        match self.lags.is_empty() {
            true => self.get(id).map(|n| n.pid),
            false => self.standing_of(id)?.pid,
        }
    }

    /// [`standing`](Self::standing) of cell `id`, while a promotion lags:
    /// whole and out of the way, so that a look with none lagging saves no
    /// register for it.
    #[cold]
    #[inline(never)]
    fn standing_of(&self, id: u32) -> Option<Standing> {
        self.get(id).map(|n| self.standing(n))
    }

    /// The cell numbered `pid` in domain `domain`, if one is.
    pub fn numbered(&self, domain: u32, pid: u32) -> Option<u32> {
        let is = |n: &&Node| {
            let s = self.standing(n);
            s.domain == domain && s.pid == Some(pid)
        };
        self.iter().find(is).map(Node::id)
    }

    /// Applies its promotion's record to cell `id`, which the walk over
    /// the promoted subtree reaches in post-order (design D2 of
    /// `tree-in-parts`): its depth, domain, number and cap. Returns its
    /// number before and after if it got one, for the signals that name
    /// it; nothing for a cell that waits for no record. Nothing changes on
    /// an error: `NoMemory` (the walk tries again, the stricter cap being
    /// read meanwhile), or `Invalid` for a cell with one below it that
    /// still waits.
    pub fn apply_lag(&mut self, id: u32) -> Result<Option<(u32, u32)>, Error> {
        let n = self.get(id).ok_or(Error::NotFound)?;
        let Some(&l) = self.waits_for(n) else {
            return Ok(None);
        };
        if l.left == 0 || !self.applied_below(id) {
            return Err(Error::Invalid);
        }
        let p = &n.policy;
        let policy = match p.cpu_max > l.cap {
            true => Some(self.shared(Policy {
                cpu_max: l.cap,
                ..Policy::clone(p)
            })?),
            false => None,
        };
        // Nothing fails from here.
        let at = self.lag_at(l.top).expect("the record just read");
        let record = &mut self.lags[at];
        record.left -= 1;
        if let Some((_, next)) = &mut record.joins {
            *next += 1;
        }
        let n = self.node_mut(id);
        n.depth -= l.shift;
        if let Some(policy) = policy {
            n.policy = policy;
        }
        let renumbered = l.joins.map(|(domain, pid)| {
            n.domain = domain;
            (core::mem::replace(&mut n.pid, pid), pid)
        });
        n.set(DONE, true);
        self.unmark_children(id);
        Ok(renumbered)
    }

    /// The walk over promoted top `top`'s subtree applied every cell below
    /// it: its record goes. `Invalid`, and nothing changes, while one
    /// waits or if `top` has no record.
    pub fn end_lag(&mut self, top: u32) -> Result<(), Error> {
        let at = self.lag_at(top).ok_or(Error::Invalid)?;
        if self.lags[at].left != 0 {
            return Err(Error::Invalid);
        }
        self.unmark_children(top);
        self.lags.remove(at);
        self.node_mut(top).set(LAG, false);
        Ok(())
    }

    /// Whether node `id` is below a promoted top whose walk is not done:
    /// it goes only after that walk, as what it promoted within the subtree
    /// would be applied twice.
    pub(super) fn in_lag(&self, id: u32) -> bool {
        !self.lags.is_empty() && self.above(id).any(|n| n.flags & LAG != 0)
    }

    /// Whether a walk other than `id`'s has its top below `id`: one pass
    /// over the nodes, as the removal of `id` takes, and a look up from
    /// each top; the caller asks only while such a walk may be open. (A
    /// list of the tops would take memory, which a seal must not: design D5
    /// of `tree-in-parts`.)
    #[cold]
    pub(super) fn walks_below(&self, id: u32) -> bool {
        let mut tops = self.iter().filter(|n| n.is_sealed());
        tops.any(|n| self.is_ancestor(id, n.id))
    }

    /// Promoted top `p` with `count` nodes moves into fresh domain `domain`
    /// at once: its cells are counted there in one change and it is
    /// numbered first, their numbers reserved after its own (room
    /// reserved). Returns the first of those.
    pub(super) fn move_counted(&mut self, p: u32, count: u32, domain: u32) -> u32 {
        let old = self.node(p).domain;
        let family = self.family_of(old);
        self.family_joined(family);
        self.open(domain, 1, count, family);
        self.leave_many(old, count);
        let at = self.domain_at(domain).expect("an open domain");
        let first = self.next_numbers(at, 0, count);
        let first = first.expect("numbers left in a fresh domain");
        let n = self.node_mut(p);
        (n.domain, n.pid) = (domain, first);
        first + 1
    }

    /// The cell whose end promoted `top` ([`promote_below`](Self::promote_below)),
    /// until the walk over `top` ended its record; `None` for any other
    /// cell.
    pub fn promoted_from(&self, top: u32) -> Option<u32> {
        self.lag_at(top).map(|at| self.lags[at].from)
    }

    fn lag_at(&self, top: u32) -> Option<usize> {
        self.lags.binary_search_by_key(&top, |l| l.top).ok()
    }

    /// The nodes above cell `id`, its parent first.
    fn above(&self, id: u32) -> impl Iterator<Item = &Node> {
        let up = |n: &&Node| self.get(n.parent);
        core::iter::successors(self.get(id), up).skip(1)
    }

    /// The record cell `n` waits for, if any. None while no promotion lags.
    #[inline]
    fn waits_for(&self, n: &Node) -> Option<&Lag> {
        match self.lags.is_empty() {
            true => None,
            false => self.waits_climb(n),
        }
    }

    /// [`waits_for`](Self::waits_for) while a promotion lags: a cell waits
    /// from its top's promotion until the walk applies it or a node between
    /// it and the top (post-order: those below are applied before).
    #[cold]
    #[inline(never)]
    fn waits_climb(&self, n: &Node) -> Option<&Lag> {
        if n.flags & (LAG | DONE) != 0 {
            return None;
        }
        let marked = |n: &&Node| n.flags & (LAG | DONE) != 0;
        let top = self.above(n.id).find(marked)?;
        self.lag_at(top.id).map(|at| &self.lags[at])
    }

    /// Whether every child of `id`, and so all below it, was applied.
    fn applied_below(&self, id: u32) -> bool {
        self.children(id).all(|c| self.node(c).flags & DONE != 0)
    }

    /// Clears the mark of the children of `id`: applied, so is all below
    /// them, which `id`'s own mark now says.
    fn unmark_children(&mut self, id: u32) {
        let mut c = self.node(id).first_child;
        while c != HOST {
            let n = self.node_mut(c);
            n.set(DONE, false);
            c = n.next_sibling;
        }
    }

    /// The records and the marks say the same (for
    /// [`check`](Self::check)).
    pub(super) fn check_lags(&self) -> Result<(), &'static str> {
        let lagging = self.iter().filter(|n| n.flags & LAG != 0);
        if lagging.map(|n| n.id).ne(self.lags.iter().map(|l| l.top)) {
            return Err("lagging tops listed wrongly");
        }
        for l in &self.lags {
            let waits = |n: &&Node| self.waits_for(n).is_some_and(|w| w.top == l.top);
            if self.iter().filter(waits).count() != l.left as usize {
                return Err("a promotion's waiting cells miscounted");
            }
            if !self.node(l.top).is_sealed() {
                return Err("a lagging top not sealed");
            }
        }
        if self
            .iter()
            .any(|n| n.flags & DONE != 0 && !self.in_lag(n.id))
        {
            return Err("an applied mark under no lagging top");
        }
        Ok(())
    }

    /// Gives cell `id` number `pid`, for tests that compare a tree whose
    /// promotion lagged with one end's, numbered in another order.
    #[cfg(test)]
    pub(crate) fn renumber_as(&mut self, id: u32, pid: u32) {
        self.node_mut(id).pid = pid;
    }
}
