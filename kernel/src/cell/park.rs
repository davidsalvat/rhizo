//! Parked cells (change `park-idle-cells`, design D3 and D4): a waiting
//! cell's page tables freed, what they mapped kept as a list
//! ([`rhizo_mm::cow::Parked`]), and built again when it runs or the host operates on it.

use super::*;

impl Host {
    /// Parks live cell `id` (design D4): frees its page tables, keeping the
    /// frames they map, with their permissions and references, in a list.
    /// It keeps its place in the scheduler and wakes as before. `false`,
    /// changing nothing, if it is not waiting in the scheduler (it has a
    /// runnable thread, a CPU runs it, it is a template or not live), is
    /// parked already, or the list does not fit in memory.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(
            dead_code,
            reason = "in-kernel tests until parking under pressure (task 2.2)"
        )
    )]
    pub fn park(&mut self, id: u32) -> bool {
        self.locked(|s| s.sched.find_mut(id).is_some_and(|live| park(live)))
    }

    /// Whether live cell `id` is parked.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code, reason = "in-kernel tests"))]
    pub fn is_parked(&mut self, id: u32) -> bool {
        self.locked(|s| s.sched.find(id).is_some_and(|l| l.parked.is_some()))
    }
}

/// Parks `live`, a cell in the scheduler that no CPU runs (see
/// [`Host::park`]). Only its own tables change, and only counts it holds
/// alone, so no [`SHARING`]. Its tag's translations are dropped on each
/// CPU's next entry into it.
#[cfg_attr(
    not(feature = "ktest"),
    allow(
        dead_code,
        reason = "in-kernel tests until parking under pressure (task 2.2)"
    )
)]
pub(super) fn park(live: &mut Live) -> bool {
    if live.parked.is_some() || live.cell.threads.is_runnable() {
        return false;
    }
    let pt = PageTable::<Format>::from_root(live.cell.root);
    let Ok(list) = pt.park(&mut DirectMap, &mut KernelFrames) else {
        return false;
    };
    live.cell.root = 0;
    live.clean = 0;
    live.parked = Some(list);
    true
}

/// Builds `live`'s tables again if it is parked: the same frames,
/// permissions and references under a new root. `false`, leaving it
/// parked, if memory cannot hold its tables.
pub(super) fn unpark(live: &mut Live) -> bool {
    let Some(list) = live.parked.take() else {
        return true;
    };
    match list.unpark(&mut DirectMap, &mut KernelFrames, &user::cell_kernel_half()) {
        Ok(pt) => {
            live.cell.root = pt.root();
            true
        }
        Err((list, _)) => {
            live.parked = Some(list);
            false
        }
    }
}

/// Drops the memory of `live`, ending, if it is parked: what its tables
/// would have held. `false` if it is not parked.
pub(super) fn release(live: &mut Live) -> bool {
    let Some(list) = live.parked.take() else {
        return false;
    };
    sharing(live.shares, || {
        list.release::<Format>(&mut DirectMap, &mut KernelFrames)
    });
    true
}
