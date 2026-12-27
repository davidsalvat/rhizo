# Tasks

## 1. The store (library)

- [x] 1.0 The table written once more, with the same bytes, before the first job
  after a boot or after a failed write of it (D3). Verify: a flush of the table
  fails and the disk goes on showing it; a volume it names is attached, written
  and `fsync`ed; the power is cut and what the disk never wrote is gone; the
  volume attaches with what it acknowledged.
- [x] 1.1 The room in the table's entry, the layout by the room and the limits
  by the shape; `create` gives room equal to the shape (D1, D5). Before #834.
  Verify: a volume made with room attaches and reads only the log of its
  shape; no two volumes overlap by their rooms; the fuzzer covers a shape over
  its room.
- [x] 1.2 Growing in the table and in an attached volume (D3). Verify: a full
  volume grows and takes the next write; the power is cut at every request of
  a growth, with commits before, during and after it, and the volume attaches
  with the old or the new size and the state of a commit no older than the
  last acknowledged; a growth without memory changes nothing.

## 2. Kernel and host

- [x] 2.1 The request in the kernel (D3, D4). Verify: in-kernel tests (x86_64
  alone: AArch64 is frozen, #867). A cell that got `ENOSPC` writes on after the growth while
  another reads; a growth refused for memory leaves free memory and the store
  as they were; one on a volume that failed is refused.
- [x] 2.2 The control protocol, `rhizo volume grow`, `--max-size`, the columns
  of `ls`, the refusal to a scoped client, the default room (D2, D4). Verify: the `control`
  step, with a restart of the VM between growth and reading.
- [ ] 2.3 A store that gets longer, and the warning about the host's disk (D2,
  D4). Verify: tests of the command line, one with less free than the volumes
  may take.

## 3. Cost and documents

- [x] 3.1 `volume.grow_ms` and the longest hold of the lock (D7). Verify: under
  100 us from 1 to 10 GiB, or the bitmaps are kept in pieces.
- [ ] 3.2 The user documents: growing, the largest size, and what happens when
  the host's disk is full.
