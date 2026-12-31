//! Network budgets and deadlines of the host's cells (change
//! `add-budgets-v2`, design D1 to D5): what the tree holds, given to the
//! sockets' buckets and to the control kernel's clock. Until the host sets
//! a first budget or deadline, every hook here is one relaxed load.

use super::*;
use rhizo_cap::{Actor, Error as TreeError, NetBudget, OnDeadline, Tree};

/// A budget or a deadline was ever set: only then do tree changes reach
/// the sockets' buckets. A static, not a field of the host: a control
/// kernel has one host, and in tests a stale `true` costs work, never
/// correctness.
static ANY: AtomicBool = AtomicBool::new(false);

/// The earliest running deadline, in the monotonic nanoseconds of
/// [`now_ns`]; `u64::MAX` while there is none. It may be early (its cell
/// ended or was suspended), never late. A static for the same reason as [`ANY`].
static NEXT_DEADLINE: AtomicU64 = AtomicU64::new(u64::MAX);

/// Whether a deadline is due (design D4): one relaxed load, and the clock
/// read only while a deadline runs.
#[cfg(feature = "control")]
pub fn deadline_due() -> bool {
    let next = NEXT_DEADLINE.load(Ordering::Relaxed);
    next != u64::MAX && now_ns() >= next
}

/// Whether a budget or deadline was ever set.
pub(super) fn any() -> bool {
    ANY.load(Ordering::Relaxed)
}

/// The time deadlines are compared at; 0 while none was ever set.
pub(super) fn clock() -> u64 {
    if any() { now_ns() } else { 0 }
}

/// `tree` changed: the sockets' buckets follow (design D2), under the
/// lock the change was made under, so that no system call finds the new
/// tree with an old budget; and [`deadline_due`] the clocks set.
pub(super) fn follow(net: &mut Net, tree: &mut Tree) {
    net.follow_budgets(tree);
    if let Some(clock) = tree.take_clock() {
        NEXT_DEADLINE.fetch_min(clock, Ordering::Relaxed);
    }
}

/// The cell for which the kernel's work takes longer, and by how many
/// nanoseconds (in-kernel tests).
#[cfg(feature = "ktest")]
static DRAG: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Each work the kernel does at the cost of cell `id`, and the freeing at its
/// end, takes `ns` longer.
#[cfg(feature = "ktest")]
pub fn drag_work_for(id: u32, ns: u64) {
    DRAG[0].store(id.into(), Ordering::Relaxed);
    DRAG[1].store(ns, Ordering::Relaxed);
}

#[cfg(feature = "ktest")]
pub(super) fn drag(id: u32) {
    if DRAG[0].load(Ordering::Relaxed) == u64::from(id) {
        let until = now_ns() + DRAG[1].load(Ordering::Relaxed);
        while now_ns() < until {
            core::hint::spin_loop();
        }
        DRAGGED.store(until, Ordering::Relaxed);
    }
}

/// Until when the last work made longer lasted at least.
#[cfg(feature = "ktest")]
pub static DRAGGED: AtomicU64 = AtomicU64::new(0);

impl Host {
    /// Moving bytes, or pages, for live cell `id` took this CPU `ns`: its CPU
    /// time, as a slice's is, against its limit from its next slice on.
    /// Between runs. Only a cell with a limit is looked for among those ready.
    pub fn charge_moved(&mut self, id: u32, ns: u64) {
        self.charge_at(id, ns, now_ns());
    }

    /// [`charge_moved`](Self::charge_moved) at `now`.
    fn charge_at(&mut self, id: u32, ns: u64, now: u64) {
        let node = self.tree.get().get(id);
        if node.is_some_and(|n| n.limits().cpu_ns != u64::MAX) {
            // Past its limit, its next slice ends it.
            let _ = self.with_live(id, |live| live.cell.charge_cpu(ns));
        }
        let cpu = crate::arch::cpu::index();
        self.locked(|s| {
            if s.sched.takes_slices() {
                s.sched.charge_work(cpu, id, ns, now);
            }
        });
    }

    /// `ns` of the host's work were for cell `id`, among others: its CPU time,
    /// and of no one whose work it was done in.
    pub(super) fn charge_part(&mut self, id: u32, ns: u64) {
        #[cfg(feature = "ktest")]
        let from = now_ns();
        #[cfg(feature = "ktest")]
        drag(id);
        #[cfg(feature = "ktest")]
        let ns = ns + now_ns() - from;
        self.charge_at(id, ns, now_ns());
        self.paid += ns;
    }

    /// Runs `op`, the host's work for `by`, who asked for it and pays with its
    /// CPU time, whatever comes of it; nobody does if the host did (design D6
    /// of `count-inherited-memory`). Work for another inside it is that one's
    /// alone.
    pub(super) fn at_cost_of<T>(&mut self, by: Actor, op: impl FnOnce(&mut Self) -> T) -> T {
        let Actor::Cell(by) = by else {
            return op(self);
        };
        self.costing(by, op).0
    }

    /// [`at_cost_of`](Self::at_cost_of) cell `by`, and when `op` was done.
    pub(super) fn costing<T>(&mut self, by: u32, op: impl FnOnce(&mut Self) -> T) -> (T, u64) {
        self.costing_beside(by, 0, op)
    }

    /// [`costing`](Self::costing), and `more` ns done for `by` before.
    #[inline(always)]
    pub(super) fn costing_beside<T>(
        &mut self,
        by: u32,
        more: u64,
        op: impl FnOnce(&mut Self) -> T,
    ) -> (T, u64) {
        let (from, before) = (now_ns(), core::mem::take(&mut self.paid));
        let done = op(self);
        #[cfg(feature = "ktest")]
        drag(by);
        let now = now_ns();
        let took = now - from;
        self.charge_at(by, took.saturating_sub(self.paid) + more, now);
        self.paid = before + took;
        (done, now)
    }

    /// Sets cell `id`'s own network budget (`Some(None)`: none, it shares
    /// its owner's) and its deadline (`Some(None)`: none), each `None`
    /// left as it is, at the host's request (decision 4: cells never set
    /// them). Refused, changing nothing, if the budget does not fit its
    /// owner's or what is carved below it ([`TreeError::Budget`]).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn set_budgets(
        &mut self,
        id: u32,
        net: Option<Option<NetBudget>>,
        deadline: Option<Option<(u64, OnDeadline)>>,
    ) -> Result<(), TreeError> {
        self.tree.get().get(id).ok_or(TreeError::NotFound)?;
        ANY.store(true, Ordering::Relaxed);
        let live = !self.stopped(id);
        let old = self.tree.get().net(id);
        let now = now_ns();
        self.tree_mut(|t| {
            if let Some(net) = net {
                t.set_net(id, net)?;
            }
            if let Some(d) = deadline
                && let Err(e) = t.set_deadline(id, d, now, live)
            {
                // Out of memory: the budget goes back as it was, which fit.
                let _ = t.set_net(id, old);
                return Err(e);
            }
            Ok(())
        })
    }

    /// The cells whose deadline is due at `now`, outermost first, with
    /// their actions; their deadlines are removed (design D3). The caller
    /// acts on each one's subtree; a cell inside another due one is left
    /// to its ancestor's action.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn expired(&mut self, now: u64) -> Vec<(u32, OnDeadline)> {
        if !any() {
            return Vec::new();
        }
        let due = self.tree_mut(|t| t.take_expired(now)).unwrap_or_default();
        let next = self.tree.get().next_deadline().unwrap_or(u64::MAX);
        NEXT_DEADLINE.store(next, Ordering::Relaxed);
        due
    }

    /// Cell `id` is suspended or made a template: its deadline's clock
    /// stops (design D3, decision 1).
    pub(super) fn pause_deadline(&mut self, id: u32) {
        if any() {
            let now = now_ns();
            self.tree_mut(|t| t.pause(id, now));
        }
    }

    /// Whether cell `id` is suspended or a template.
    fn stopped(&self, id: u32) -> bool {
        self.is_suspended(id) || self.templates.iter().any(|(c, ..)| c.id == id)
    }

    /// Cell `id` was promoted, perhaps with an ancestor's deadline: its
    /// clock runs only while the cell does.
    pub(super) fn pause_if_stopped(&mut self, id: u32) {
        if any() && self.stopped(id) {
            self.pause_deadline(id);
        }
    }

    /// Cell `id` runs again, resumed or copied from a template: its
    /// deadline's clock goes on with the time it had left.
    pub(super) fn resume_deadline(&mut self, id: u32) {
        if any() {
            let now = now_ns();
            self.tree_mut(|t| t.resume(id, now));
        }
    }
}

/// The cell whose budget cell `id`'s sockets charge, and what is left of it.
#[cfg(feature = "ktest")]
pub fn charged(id: u32) -> Option<(u32, NetBudget)> {
    let (owner, b) = with_net(|net| net.charged(id))?;
    let (bps, conns) = (b.bps, b.conns);
    Some((owner, NetBudget { bps, conns }))
}

/// When [`deadline_due`] looks again.
#[cfg(feature = "ktest")]
pub fn next_deadline() -> u64 {
    NEXT_DEADLINE.load(Ordering::Relaxed)
}
