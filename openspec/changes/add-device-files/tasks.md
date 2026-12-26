# Tasks

- [x] 1.1 `/dev` in `rhizo-fs` (D1 to D3). Verify: host tests that name,
  list and open each file by absolute and relative paths; every way to change
  `/dev` is refused; descriptors and a working directory there go through a
  snapshot, and a forged number is refused.
- [x] 1.2 Calls on the devices, `utimensat` and `fchdir` (D4, D5). Verify:
  `devices.c` prints the same as a cell and on Linux; host tests of a long
  read cut at every piece, copied in the middle, and with its descriptor
  closed.
- [ ] 1.3 Both architectures, and the instruction counts, in the joined run.
  Verify: no gated count over its baseline.
