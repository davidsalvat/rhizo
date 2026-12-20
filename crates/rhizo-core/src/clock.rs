//! Calibrating the CPU's cycle counter against a reference counter (the
//! PIT on x86_64) robustly against delays (design D1 of
//! `fix-pit-calibration`, as the local APIC timer's calibration does since
//! `fix-tcg-clock-rate`): each reading of the reference is bracketed by two
//! reads of the cycle counter, and of several readings the tightest is
//! kept, timed at its midpoint. A delay between the reads (code translated
//! under emulation, the VMM's thread descheduled by a busy host) widens
//! that reading only, so it is not kept. Polling for the moment the
//! reference reaches a count adds such a delay to the window instead.

/// One read of the reference counter (`count`), with the cycle counter read
/// just before and just after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub before: u64,
    pub count: u64,
    pub after: u64,
}

/// Of `readings`, the one with the fewest cycles between its two reads, as
/// (the cycle counter at its midpoint, its count); `None` if there is none.
/// The first of equally tight ones wins.
pub fn tightest(readings: impl IntoIterator<Item = Reading>) -> Option<(u64, u64)> {
    readings
        .into_iter()
        .min_by_key(|r| r.after.wrapping_sub(r.before))
        .map(|r| (r.before + r.after.wrapping_sub(r.before) / 2, r.count))
}

/// The cycle counter's frequency, in Hz: `cycles` of it while the reference,
/// counting at `reference_hz`, counted `ticks`; `None` for no ticks.
pub fn frequency(cycles: u64, ticks: u64, reference_hz: u64) -> Option<u64> {
    (ticks > 0).then(|| (u128::from(cycles) * u128::from(reference_hz) / u128::from(ticks)) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reference read at cycle `at`, with `delay` cycles lost before the
    /// read completes (the reading's width grows by it).
    fn reading(at: u64, count: u64, delay: u64) -> Reading {
        Reading {
            before: at - 10,
            count,
            after: at + 10 + delay,
        }
    }

    #[test]
    fn the_tightest_reading_wins_whatever_its_place() {
        let readings = [
            reading(1_000, 5, 3_000_000),
            reading(2_000, 6, 0),
            reading(3_000, 7, 40),
        ];
        assert_eq!(tightest(readings), Some((2_000, 6)));
        assert_eq!(tightest([]), None);
    }

    /// The fault behind `fix-pit-calibration`: a 10 ms window whose end is
    /// noticed 1.4 ms late (the VMM's thread descheduled) measured a
    /// frequency 14% too high, and every wait 12% short. Bracketed
    /// readings with one undelayed read at each end give the right one.
    #[test]
    fn a_delayed_reading_does_not_move_the_frequency() {
        const HZ: u64 = 2_100_000_000; // cycles per second
        const PIT_HZ: u64 = 1_193_182;
        const TICKS: u64 = 11_932;
        let cycles_at = |ticks: u64| 5_000_000 + ticks * HZ / PIT_HZ;
        let late = 1_400_000 * HZ / 1_000_000_000; // 1.4 ms of cycles
        // Polling: the end is the cycle counter after the delay.
        let polled = frequency(cycles_at(TICKS) + late - cycles_at(0), TICKS, PIT_HZ).unwrap();
        assert!(polled > HZ * 113 / 100, "{polled}");
        // Bracketed: the delayed reading is passed over.
        let start = tightest([reading(cycles_at(0), 60_000, 0)]).unwrap();
        let end = tightest([
            reading(cycles_at(TICKS), 60_000 - TICKS, late),
            reading(cycles_at(TICKS + 3), 60_000 - TICKS - 3, 0),
        ])
        .unwrap();
        let hz = frequency(end.0 - start.0, start.1 - end.1, PIT_HZ).unwrap();
        assert!(hz.abs_diff(HZ) < HZ / 100_000, "{hz}");
    }

    #[test]
    fn no_ticks_no_frequency() {
        assert_eq!(frequency(1_000, 0, 1_193_182), None);
        assert_eq!(
            frequency(2_100_000_000, 1_000_000_000, 1_000_000_000),
            Some(2_100_000_000)
        );
    }
}
