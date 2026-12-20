# Design

## D1. Bracketed readings of the PIT's count

`pit_frequency` programs channel 2 in mode 0 from `0xffff` (55 ms) with
its gate on, and makes one warm-up reading. That reading loads the count
and gets the code translated under emulation. Then:

1. It takes a reading `(t0, c0)`.
2. It polls the latched count until it is at least 11,932 ticks (10 ms)
   below `c0`.
3. It takes a reading `(t1, c1)`.

The frequency is `(t1 - t0) * 1,193,182 / (c0 - c1)`.

A reading is eight reads of the latched count (a latch command and two
byte reads), each bracketed by TSC reads. The one with the fewest cycles
between its brackets is kept, timed at their midpoint
(`rhizo_core::clock::tightest`). This is what the APIC timer's
calibration does since `fix-tcg-clock-rate`.

The poll in step 2 only decides when to stop. However late it notices,
the window is measured by the two readings, and each of them is wrong by
at most half its own width.

If channel 2's output is high after the second reading, the count ran
out and wrapped, so `c0 - c1` is not the ticks elapsed. That window is
measured again, at most three times; then the PIT is not used and the
APIC timer is.

**Why not take the median of several polled windows?** Under the load
measured in the proposal, 40% of polled windows were off by more than
5%, so a median of three would still be off often. The bracketed
reading needs only one undelayed read at each end out of eight.

**Cost.** The calibration runs once per boot, lazily, at the first
conversion of cycles to time, never on the boot path. One reading costs
eight latches (24 port accesses) instead of one poll. The window stays
about 10 ms.

## D2. Tested on the host

`rhizo_core::clock` holds the selection (`tightest`) and the arithmetic
(`frequency`). The host test replays the failure: a 10 ms window whose
end is noticed 1.4 ms late.

- Polling measures a frequency 14% high.
- Bracketed readings, one delayed and one not, measure it within 0.001%.

The kernel's `the_clock_runs_at_the_apic_timer_s_rate` already checks
every boot's calibration against 50 ms of the APIC timer within 0.05%.
