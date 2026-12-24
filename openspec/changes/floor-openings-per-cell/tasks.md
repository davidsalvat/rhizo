# Tasks

- [x] 1.1 The mark on a rule, in `intersect`, placing, narrowing and moving.
  Verify with property tests against a simple model: no child has a mark its
  parent lacks after any sequence of requests; intersection is commutative in
  what is marked; `full` marks nothing, and is within `any:0.0.0.0/0` alone.
- [x] 1.2 `Net::allows` with marks, once the floor has refused. Verify with host
  tests: two networks with the same destination and one mark; a mark taken from
  a live connection; the gateway opened by a mark.
- [x] 1.3 Protocol version 13. Verify with host tests: round trips, the bit
  refused where D6 says, version 12 read and written as before.
- [x] 1.4 The kernel and `rhizo`. Verify with in-kernel tests of forks, template
  copies, suspend and resume, children (one asking for `full` and one for a
  range under a marked parent, one there before the mark), and a file loaded; of
  a neighbour with `full` that keeps trying while the cell with the mark
  connects and ends, and never connects; and the `control` test step with a
  model on the gateway and a second cell with `full`.
- [x] 1.5 `net.egress_check_insns` no higher than before the change. Verify with
  the instruction counts of CI, before and after, on both architectures.
- [x] 1.6 `net.egress_opened_insns`, new: the model reached through a carved
  opening before the change and through a mark after it. Verify with the same
  counts, both figures in the pull request.
