# Tasks

- [x] 1.1 `/dev` in `rhizo-fs` (D1 to D3). Verify: host tests that name,
  list and open each file by absolute and relative paths; every way to change
  `/dev` is refused; descriptors and a working directory there go through a
  snapshot, and a forged number is refused.
- [x] 1.2 Calls on the devices, `utimensat` and `fchdir` (D4, D5). Verify:
  `devices.c` prints the same as a cell and on Linux; host tests of a long
  read cut at every piece, copied in the middle, and with its descriptor
  closed.
- [x] 1.3 Both architectures, and the instruction counts, in the joined run.
  Verify: no gated count over its baseline.
  Accepted with #823: `cell.file_write_read_insns` on x86_64, 3,881,734 to
  3,960,678, of which 4,391 are of this change.
