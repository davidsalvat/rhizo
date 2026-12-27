# Tasks

- [x] 1.1 One pool for the machine, taken from and given back to whatever
  host a cell belongs to.
  Verification: a test with two hosts alive, on both architectures; the
  instruction counts of a switch and a spawn do not grow.
  Accepted with #809: a switch 844 to 847 and a spawn 8,384 to 8,392 on
  x86_64; #861 then took a switch to 828.
- [x] 1.2 The check at unflushed entries in in-kernel test builds.
  Verification: it fires with a pool per host; the in-kernel tests pass on
  KVM with 1 and 4 CPUs.
- [x] 1.3 `volume_colluders` makes its volumes before the host it watches.
  Verification: it passes; the test with two hosts covers what it met.
