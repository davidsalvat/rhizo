//! Network budgets and deadlines of the host's cells (change
//! `add-budgets-v2`, design D1 to D5): what the tree holds, given to the
//! sockets' buckets and to the control kernel's clock. Until the host sets
//! a first budget or deadline, every hook here is one relaxed load.

use super::*;
use rhizo_cap::{Error as TreeError, NetBudget, OnDeadline};

/// A budget or a deadline was ever set: only then do tree changes reach
/// the sockets' buckets. A static, not a field of the host: a control
/// kernel has one host, and in tests a stale `true` costs work, never
/// correctness.
static ANY: AtomicBool = AtomicBool::new(false);

/// The earliest running deadline, in the monotonic nanoseconds of
/// [`now_ns`]; `u64::MAX` while there is none. It may be early (its cell
/// ended), never late. A static for the same reason as [`ANY`].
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

fn budget(b: NetBudget) -> rhizo_net::Budget {
    rhizo_net::Budget {
        bps: b.bps,
        conns: b.conns,
    }
}

impl Host {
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
        self.tree_mut(|t| t.take_expired(now)).unwrap_or_default()
    }

    /// The tree changed: gives every network the bucket its cell charges
    /// (design D2), and the next deadline to [`deadline_due`]. Called by
    /// `tree_mut` once a budget or deadline was set.
    #[cold]
    #[inline(never)]
    pub(super) fn budgets_changed(&mut self) {
        let tree = self.tree.get();
        let mut rows = Vec::new();
        let mut last = None;
        for n in tree.iter() {
            let id = n.id();
            if let Some(owner) = tree.owner(id) {
                if last.is_none_or(|(o, _)| o != owner) {
                    last = tree.own_net(owner).map(|b| (owner, b));
                }
                if let Some((_, b)) = last {
                    rows.push((id, owner, budget(b)));
                }
            }
        }
        rows.sort_unstable_by_key(|&(n, ..)| n);
        let next = tree.next_deadline().unwrap_or(u64::MAX);
        NEXT_DEADLINE.store(next, Ordering::Relaxed);
        with_net(|net| net.set_budgets(&rows));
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

#[cfg(feature = "ktest")]
pub fn no_budgets() {
    ANY.store(false, Ordering::Relaxed);
}
