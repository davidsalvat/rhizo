# Tasks

## 1. A cell's own files

- [ ] 1.1 `crates/rhizo-fs/src/locks.rs`: ranges with conflicts, merging and
  splitting, bounds and cost (D1, D3). Verify: a property test against a
  model of one entry per byte.
- [ ] 1.2 `flock` and `fcntl` in `rhizo-abi`, waits in one cell (D2), the
  copies and the `flock` bits (D5). `lock_requests_fail_on_every_kind_of_file`
  becomes the test of the errors that stay. Verify: `locks.c` prints the same
  as a cell and on Linux; a host test of a copy and of a suspend while a lock
  is held; one that forged bits are refused, and the bits in the reach of the
  fuzzer of saved files.
- [ ] 1.3 SQLite in the CPython cell makes, writes and reads a database in a
  file, and again after a suspend. Verify: an in-kernel test on both
  architectures.

## 2. Between cells

- [ ] 2.1 Locks in a volume: numbers of mounts, `ViewFd`, `share`, the
  holder's memory, `ENOLCK` through a read-only view (D1, D3, D4). Verify:
  host tests of two receivers, of a revoked view and of a cell that ends.
- [ ] 2.2 Copies and suspend with a lock in a volume: `EIO` (D5). Verify: a
  host test for each kind of lock, and an in-kernel test in which another cell
  gets the lock at the suspend.
- [ ] 2.3 Waking (D2). Verify: an in-kernel test with 4 CPUs in which two
  cells add to one counter under a lock 1,000 times each, and none is lost;
  one in which the holder is killed while another waits.
- [ ] 2.4 Counts and time: no gated count over its baseline, and a look
  through the locks of 64 cells with 256 each stays under 20 us, or the locks
  get a list for each inode.
