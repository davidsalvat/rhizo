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
