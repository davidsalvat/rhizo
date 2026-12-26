# Tasks

- [ ] 1.1 Drop everything at a flushing entry, and after a fork.
  Verification: the in-kernel tests pass on both architectures, with KPTI
  on and off; repeated boots on machines where the tests failed before pass.
- [ ] 1.2 Measure what it costs.
  Verification: times before and after, by turns on one machine, on two
  kinds of machine, in the pull request; the instruction counts pass.
