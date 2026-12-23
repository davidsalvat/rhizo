# Tasks

- [ ] 1.1 The mark on a rule, in `intersect`, placing, narrowing and moving.
  Verify with property tests against a simple model: no child has a mark its
  parent lacks after any sequence of requests; intersection is commutative in
  what is marked; `full` marks nothing.
- [ ] 1.2 `Net::allows` with marks, once the floor has refused. Verify with host
  tests: two networks with the same destination and one mark; a mark taken from
  a live connection; the gateway opened by a mark.
- [ ] 1.3 Protocol version 13. Verify with host tests: round trips, the bit
  refused where D6 says, version 12 read and written as before.
- [ ] 1.4 The kernel and `rhizo`. Verify with in-kernel tests of forks, template
  copies, suspend and resume, children, and a file loaded; and the `control`
  test step with a model on the gateway and a second cell with `full`.
- [ ] 1.5 `net.egress_check_insns` no higher than before the change. Verify with
  the instruction counts of CI, before and after, on both architectures.
