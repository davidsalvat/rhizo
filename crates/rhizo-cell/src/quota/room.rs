//! Room for the private copies cells take before they leave their domain
//! (design D6 of `count-inherited-memory`).

use super::{Meter, Quota, RESERVE};

/// Frames set aside for private copies, given back as it goes out of scope.
#[derive(Debug, Default)]
pub struct CopyRoom(u64);

impl CopyRoom {
    /// Sets aside as many more as make `frames`; `admit` says whether so many
    /// fit, and sets them aside if they do.
    pub fn up_to(&mut self, frames: u64, admit: impl FnOnce(u64) -> bool) -> bool {
        let more = frames.saturating_sub(self.0);
        let fits = more == 0 || admit(more);
        if fits {
            self.0 += more;
        }
        fits
    }

    /// A copy that takes at most `need` of these frames, counted by the meter
    /// it is given, and how many it took.
    pub fn copy<T>(
        &mut self,
        need: u64,
        copy: impl FnOnce(&Meter) -> Option<T>,
    ) -> Option<(T, u64)> {
        // They are the limit of the copy's meter meanwhile.
        let used = Meter::new(0, u64::MAX);
        RESERVE.add(used.move_limit(need) - need as i64);
        let copy = copy(&used);
        let left = need - used.used();
        RESERVE.add(used.move_limit(u64::MAX) + left as i64);
        self.0 -= used.used();
        copy.map(|copy| (copy, used.used()))
    }

    /// Replaces the pages `meter` counts by a copy of at most `need` frames,
    /// `own` of them set aside by its limit (see [`Meter::room_for`]) and the
    /// rest by this. `replace` gives the old pages back through the meter.
    /// `false`, changing nothing, if there is no copy.
    ///
    /// With a limit, as many are set aside here afterwards as before, at no
    /// moment free in between: what the old pages counted is free then, or
    /// out of the pot, and the limit held it. Fewer by what the copy counts
    /// past the limit and the old pages did not: tables of 2 MiB pages that
    /// were copied into 4 KiB pages.
    pub fn replace<T>(
        &mut self,
        meter: &mut Meter,
        (need, own): (u64, u64),
        copy: impl FnOnce(&Meter) -> Option<T>,
        replace: impl FnOnce(T, &mut Meter),
    ) -> bool {
        let (limit, was, room) = (meter.limit(), meter.used(), self.0);
        RESERVE.add(meter.move_limit(limit - own) + own as i64);
        self.0 += own;
        let Some((new, used)) = self.copy(need, copy) else {
            self.0 -= own;
            RESERVE.add(meter.move_limit(limit) - own as i64);
            return false;
        };
        replace(new, meter);
        let mut change = meter.move_limit(u64::MAX);
        meter.set_pages(used);
        change += meter.move_limit(limit);
        if limit < Quota::NONE.frames() {
            let back = room.saturating_sub(meter.used().saturating_sub(limit.max(was)));
            change += back as i64 - self.0 as i64;
            self.0 = back;
        }
        RESERVE.add(change);
        true
    }
}

impl Drop for CopyRoom {
    fn drop(&mut self) {
        RESERVE.release(self.0);
    }
}
