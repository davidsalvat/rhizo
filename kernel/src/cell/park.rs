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
    let Some(list) = live.parked.take() else {
        return Unparked::Back;
    };
    let half = user::cell_kernel_half();
    let built = match live.frames.is_family() {
        // Those set aside for it.
        _ if live.frames.limit() < Quota::NONE.frames() => live.frames.restoring(0, || {
            list.unpark(&mut DirectMap, &mut cell_frames(&live.frames), &half)
        }),
        true => list.unpark(&mut DirectMap, &mut cell_frames(&live.frames), &half),
        false => list.unpark(&mut DirectMap, &mut KernelFrames, &half),
    };
    match built {
        Ok(pt) => {
            live.cell.root = pt.root();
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
