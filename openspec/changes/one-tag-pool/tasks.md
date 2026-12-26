# Tasks

- [ ] 1.1 One pool for the machine, taken from and given back to whatever
  host a cell belongs to.
  Verification: a test with two hosts alive, on both architectures; the
  instruction counts of a switch and a spawn do not grow.
- [ ] 1.2 The check at unflushed entries in in-kernel test builds.
  Verification: it fires with a pool per host; the in-kernel tests pass on
  KVM with 1 and 4 CPUs.
