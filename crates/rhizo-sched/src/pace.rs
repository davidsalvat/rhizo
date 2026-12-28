//! When the boot CPU may move cells' bytes to the host again (change
//! `publish-ports`, design D6): work the kernel does for cells, that no
//! cell's slice pays for.

/// The longest a pass moves bytes before cells run, but for the piece it is
/// at.
pub const PASS_NS: u64 = 2_000_000;
/// How much longer cells run after a pass than it took.
const CELLS: u64 = 5;

/// After a pass the cells have the CPU for [`CELLS`] times as long, however
/// short their slices: while they want it, moving takes a sixth of it.
#[derive(Debug, Clone, Default)]
pub struct Pace {
    /// Time the cells are still to have.
    owed: u64,
}

impl Pace {
    /// Nothing moved yet.
    pub const fn new() -> Self {
        Self { owed: 0 }
    }

    /// A pass took `ns`. What was owed before it is not any more: the cells
    /// had it, or none was ready to.
    pub fn moved(&mut self, ns: u64) {
        self.owed = ns * CELLS;
    }

    /// The cells had the CPU for `ns`.
    pub fn ran(&mut self, ns: u64) {
        self.owed = self.owed.saturating_sub(ns);
    }

    /// Whether the cells had their time.
    pub fn is_due(&self) -> bool {
        self.owed == 0
    }
}

/// The longest requests are answered, the one at hand finished, before
/// cells that want the CPU have it (change `requests-leave-the-cpu`,
/// design D2).
pub const ASKS_NS: u64 = 2_000_000;

/// Takes steps, one at least, until `step` returns an end or one is over at
/// `until_ns`; `step` is given the time it starts at. The clock is read
/// after each: the one that passed `until_ns` is the last, however long.
pub fn steps<T>(
    until_ns: u64,
    mut clock: impl FnMut() -> u64,
    mut step: impl FnMut(u64) -> Option<T>,
) -> Option<T> {
    let mut now = clock();
    loop {
        if let Some(end) = step(now) {
            return Some(end);
        }
        now = clock();
        if now >= until_ns {
            return None;
        }
    }
}

/// Requests and transfer parts against the cells' slices (design D2 and
/// D3 of `requests-leave-the-cpu`, task 2.2 of
/// `speed-up-snapshot-transfers`): [`ASKS_NS`] of them, then cells are
/// owed one slice ([`SLICE_NS`](crate::SLICE_NS)) of time they ran,
/// however long the last request or how many there were.
#[derive(Debug, Clone, Default)]
pub struct Turn {
    /// Request time since cells last had a whole slice.
    spent: u64,
    /// How long cells ran since `spent` reached [`ASKS_NS`].
    had: u64,
}

impl Turn {
    /// No request yet.
    pub const fn new() -> Self {
        Self { spent: 0, had: 0 }
    }

    /// A request or a part took `ns`. Once requests reach [`ASKS_NS`],
    /// cells are owed one slice; more requests (while no cell wanted the
    /// CPU) owe them nothing more.
    pub fn moved(&mut self, ns: u64) {
        if self.spent < ASKS_NS {
            self.spent += ns;
            if self.spent >= ASKS_NS {
                self.had = 0;
            }
        }
    }

    /// Cells had the CPU for `ns`: a whole slice since requests reached
    /// [`ASKS_NS`] starts a new turn. Time alone clears nothing.
    pub fn ran(&mut self, ns: u64) {
        self.had += ns;
        if self.had >= crate::SLICE_NS {
            (self.spent, self.had) = (0, 0);
        }
    }

    /// What is left of [`ASKS_NS`] before cells are owed their slice.
    pub fn left_ns(&self) -> u64 {
        ASKS_NS.saturating_sub(self.spent)
    }

    /// Whether requests may go on beside cells that want the CPU.
    pub fn is_due(&self) -> bool {
        self.left_ns() > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Bytes move without a limit while no cell is ready: the first that is
    /// waits for the last pass only, and so do the bytes behind it.
    #[test]
    fn passes_no_cell_waited_for_are_not_owed() {
        let mut pace = Pace::new();
        for _ in 0..1000 {
            pace.moved(PASS_NS);
        }
        pace.ran(CELLS * PASS_NS - 1);
        assert!(!pace.is_due());
        pace.ran(1);
        assert!(pace.is_due());
    }

    /// Requests of under [`ASKS_NS`] add up; once there, one slice is owed
    /// whatever follows, and only a whole slice clears it.
    #[test]
    fn requests_add_up_to_one_slice() {
        let mut turn = Turn::new();
        turn.moved(1_900_000);
        turn.ran(crate::SLICE_NS - 1);
        assert_eq!(turn.left_ns(), 100_000);
        turn.moved(150_000);
        assert!(!turn.is_due());
        turn.moved(50 * ASKS_NS);
        turn.ran(crate::SLICE_NS - 1);
        assert!(!turn.is_due());
        turn.ran(1);
        assert_eq!(turn.left_ns(), ASKS_NS);
    }

    /// No step starts at `until_ns` or later but the first, and none that may
    /// start is left out.
    #[test]
    fn no_step_starts_once_the_time_is_over() {
        for (until, starts) in [(100, &[0, 40, 80][..]), (80, &[0, 40]), (0, &[0])] {
            let (time, mut started) = (core::cell::Cell::new(0), std::vec::Vec::new());
            let end = steps(
                until,
                || time.get(),
                |now| {
                    started.push(now);
                    time.set(now + 40);
                    None::<()>
                },
            );
            assert_eq!((end, &started[..]), (None, starts), "until {until}");
        }
        assert_eq!(steps(0, || 7, Some), Some(7));
    }

    proptest! {
        /// Whatever the lengths of requests and slices: when a request
        /// starts with a cell ready, requests since the cells' last whole
        /// slice took at most [`ASKS_NS`] and the last one; and cells are
        /// never owed more than one slice.
        #[test]
        fn requests_leave_the_cpu(
            steps in proptest::collection::vec((1..3 * ASKS_NS, 1u64..20_000_000, any::<bool>()), 1..300),
        ) {
            let mut turn = Turn::new();
            let (mut since, mut last, mut had) = (0u64, 0u64, 0u64);
            for (ask, slice, ready) in steps {
                if ready {
                    // Cells run while they are owed.
                    while !turn.is_due() {
                        prop_assert!(had < crate::SLICE_NS);
                        turn.ran(slice);
                        had += slice;
                        if had >= crate::SLICE_NS {
                            (since, had) = (0, 0);
                        }
                    }
                    prop_assert!(since <= ASKS_NS + last);
                }
                turn.moved(ask);
                since += ask;
                last = ask;
            }
        }
    }

    proptest! {
        /// Whatever the lengths of passes and slices, moving never took more
        /// than a sixth of the time when a pass starts, and starts at the
        /// first slice's end that allows it.
        #[test]
        fn moving_takes_a_sixth(
            steps in proptest::collection::vec((1..2 * PASS_NS, 1u64..20_000_000), 1..200),
            short in any::<bool>(),
        ) {
            let mut pace = Pace::new();
            let (mut moved, mut ran) = (0u64, 0u64);
            for (pass, slice) in steps {
                prop_assert!(5 * moved <= ran);
                prop_assert!(pace.is_due());
                pace.moved(pass);
                moved += pass;
                // Slices of cells that block at once, among others.
                let slice = if short { slice / 1000 + 1 } else { slice };
                let mut had = 0;
                while !pace.is_due() {
                    prop_assert!(had < 5 * pass);
                    pace.ran(slice);
                    had += slice;
                }
                ran += had;
            }
        }
    }
}
