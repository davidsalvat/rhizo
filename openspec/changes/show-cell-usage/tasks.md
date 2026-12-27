# Tasks

Order: 1 and 2 are a pull request each. 2.1 takes control protocol version
17 (reserved), after version 16 (`add-volumes`) is in.

## 1. The count

- [x] 1.1 `rhizo-sched`: the table of counts and the one test (D2). Verify with host property tests: with and without counts the same entries run in the same order, round robin and by weight; a count is the sum of the slices charged; an entry that leaves takes its count with it; ten minutes without a question stop it, a question before then does not; with 65,000 counted, the entries looked at by a slice, an end and an insertion
- [x] 1.2 The counts of D5 unchanged on both architectures. Verify with CI's counts before and after; in the pull request also the count of a switch while one cell is counted
  A call is level and the others moved 0.25 % at most (#811).
- [x] 1.3 In-kernel tests on both architectures: two spinning cells on one CPU count the time that passed, within 5 %; a cell of two threads on two CPUs counts both; a cell with the timer of `timers_no_thread_runs_for_are_charged` and no limit counts at least nine tenths of what its domain is charged; a copy starts at nothing

## 2. The request and the command

- [x] 2.1 Protocol version 17: `usage` and its rows, checked decoding. Verify with host tests: round trips, hostile bytes, version 16 as before
- [ ] 2.2 `kernel/src/control/usage.rs` (D1, D3). Verify with in-kernel tests: a cell that holds a known number of pages, sockets and descriptors; suspended and resumed, one CPU time; a scoped question outside its subtree refused and audited, one inside not audited; short of memory; a part that stops by its time, with cells in long calls on the other CPUs (counted in rows done past the time, not timed); the table moved aside is given back
  In main (#839, in #852) with its tests. Left: the part that stops by its time
  runs beside cells that compute, not beside cells in long calls.
- [x] 2.3 `rhizo stats [<id>] [--json]` (D1, D4), its help. Verify with host tests of the table and the JSON (a label with a quote and a control character, an unknown figure) and the `control` step: a spinning cell asked about twice
- [ ] 2.4 README, and what a scoped client learns in `docs/security.md`
  The README is done. Left: `docs/security.md`.
