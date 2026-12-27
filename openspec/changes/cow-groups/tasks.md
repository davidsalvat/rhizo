# Tasks

Starts after #497 (`smaller-diffs` D1), which changes the same functions.

## 0. Design

- [x] 0.1 Proposal, design and delta specs, with the figures of run 51668058798 in D2 and the build chosen, its margin for MicroPython stated; verify `openspec validate cow-groups --strict`

## 1. Library

- [x] 1.1 `rhizo-hal`: `Tlb::flush_some` (D6), default one `flush_page` per part; verify a host test that it flushes exactly the parts given
- [x] 1.2 `rhizo-mm`: `Frames::alloc_spare` (default `alloc_copy`, D4) for a group's parts; the group from a page's second write, the parts as D5 lists them, the refusal that stops a group (D4), `PROMOTE` in groups (D2); verify `cargo test -p rhizo-mm` with:
  - `fork_x86_64` and `fork_aarch64` unchanged (a first write takes exactly 4 frames);
  - a second write in the same group takes exactly `GROUP − 1` frames more, and its `RecordingTlb` holds exactly those parts' addresses;
  - in a group half private already, the parts no longer shared are made writable with no frame taken and no flush;
  - clean, read-only, write-or-execute and invalid parts are left as they were, word for word;
  - frames that refuse after `k` copies: the write resolves, exactly `k` parts are private, the rest are still copy-on-write, and every frame goes back at the end;
  - promotion at the `PROMOTE`th fault, and none before;
  - a fork of a fork: each hierarchy reads its own bytes, and every frame goes back at the end
- [x] 1.3 `rhizo-mm`: property test: on random writes to split pages of two hierarchies, both on both formats, each address reads what its own hierarchy last wrote, and frames balance at teardown; verify `cargo test -p rhizo-mm`

## 2. Kernel

- [x] 2.0 `CopyFrames::alloc_spare`: a frame only above the low mark, never dropping images nor waiting for a report (D4); verify an in-kernel test that, with memory at the low mark, a second write in a group takes exactly one frame and resolves, on both architectures

- [x] 2.1 `CellTlb::flush_some` and the AArch64 `CpuTlb::flush_some` with one barrier pair (D6); verify clippy on both targets and the in-kernel fork and copy-on-write tests on both architectures
- [ ] 2.2 In-kernel test: a tracked cell writes one part of a 2 MiB page it alone holds, is forked, the copy writes two other parts of one group and is saved as a diff, and the diff holds exactly the three pages written (D7); verify `cargo xtask test --only ktest` on both architectures

## 3. Benchmarks

- [ ] 3.0 The rule measured in this change's own pull request, before it merges (decided by the coordinator): alternating jobs of main and the change on real machines, 3 rounds each, for `workload.python_warm_us`, `workload.node_warm_us`, `cell.fork_touch_us` and the bytes per fork; the design's bytes, which follow from the count, are replaced with the measured ones; verify the figures are in the design and the pull request
  #730 has `python_warm`, `fork_touch` and the bytes of a fork, on three
  machines. Left: `node_warm`, and the figures in the design.

- [ ] 3.1 `workload.python_fork_bytes`, `workload.node_fork_bytes`, `workload.agent_branch_bytes` (D9), and `cell.large_write_bytes` unchanged; verify `cargo xtask bench --icount-only --check` on both architectures, and a timing run with the bytes printed
