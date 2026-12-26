# Tasks

Each task is one pull request. The code starts after that of `tree-in-parts`
(tasks 3.1 to 3.6), `bound-long-calls` (1.2, and 3.2 for files) and
`count-inherited-memory` 2.1. `live.rs` and `sched.rs` are hotspots, and
`snapshot.rs` has owners: ask before 2.1 and 3.1. This
change is archived after `tree-in-parts`, one of whose requirements it modifies.

## 1. Measure, then the steps

- [ ] 1.1 Counts on both architectures, with a throwaway build: the end of cells
  with 64 MiB in 4 KiB pages, in split 2 MiB pages, parked, with files, and
  resumed with pages pending; dropping a snapshot of 64 MiB; `freeze`; the
  charge of an end, by itself and with its parent, by weight (D7); and taking a 4 KiB page with `mmap` (D5). On KVM, the longest request while a
  1 GiB cell ends and is copied. Verify: the figures replace the estimates in
  the design, and a step that passes 0.5 M instructions is made smaller.
- [ ] 1.2 `rhizo-mm`: freeing a user half, and a parked one, that stops after a
  number of references and goes on (D1). Verify: a property test over random
  tables, with shared tables and split pages: whatever the stops, and with
  other holders ending or writing between them, the same frames come back as
  in one go, each once; `cell.fork_insns`, `cell.crowded_kill_insns` and
  `cell.crowded_end_insns` level with main on both architectures.
- [ ] 1.3 `rhizo-snapshot`: a snapshot's frames given back in steps. Verify: a
  host test that stops after every step, and drops the rest half way.

## 2. The end of a cell

- [ ] 2.1 Ending cells (D2, D4). Verify, in the kernel on both architectures: a
  cell on the same CPU gets its slices while one of 64 MiB in 4 KiB pages ends
  (fails on main); after every step free frames are at least what is set
  aside, beside a cell that takes all it can; a parent told of a child's end
  makes the next one at its whole budget; a copy that shares pages with an
  ending cell writes and ends meanwhile, on 4 CPUs; suspend, copy, freeze and
  input find no live cell; a cell past its CPU quota, and one under a CPU cap,
  still end; no frame is lost; the shares of the scenario "Children that take
  memory and exit", with children of 16 MiB, with grandchildren that end with
  their parent, and with children ended by `SIGKILL` (each fails on main); many
  large cells ended by `SIGKILL` in one turn, with `ps` answered meanwhile.
- [ ] 2.2 The host's kills by parts, inside one cell too, and walks that meet an
  ending cell (D3). Verify: `ps` is answered while a large cell is killed; a
  `kill --tree` and a `suspend --tree` over an ending cell; the kill's reply
  comes once the memory is free; a kill of a small cell is answered in the same
  turn.
- [ ] 2.3 A cell without a limit asks again while a root ends (D4). Verify: a
  cell that faults with no memory left while a large one ends goes on, and
  fails without this; one that faults while nothing ends, or while cells end
  without end, is ended within 100 ms.
- [ ] 2.4 Files' blocks, after 3.2 of `bound-long-calls`. Verify: as 2.1, for a
  cell with a file of 64 MiB.
- [ ] 2.5 The old program of a cell that calls `execve` (`add-cell-processes` D4,
  `slice.rs`'s `replace`), which is freed in one hold today. Verify: a cell on
  the same CPU gets its slices while one with 64 MiB in 4 KiB pages starts
  another program; that cell killed and suspended half way.

## 3. The first copy

- [ ] 3.1 Pages brought in by parts before a copy, asked by the host or by the
  cell itself (D6). Verify: `ps` is answered while a loaded cell of 64 MiB is
  first copied (fails on main); the cell ended, killed and suspended half way,
  the last one resumed with its memory whole; memory that runs short half way;
  the copy holds what the cell wrote while it waited.
- [ ] 3.2 The same for suspend, `suspend --tree`, freeze and the load of a
  template, and what a cut `mmap` or `brk` leaves (D6). Verify: as 3.1 for each;
  the subtree is of one moment; a cell suspended in the middle of a cut `mmap`
  ends with the memory of an uncut one.

## 4. Measures

- [ ] 4.1 `cell.end_hold_insns` and `cell.copy_hold_insns` (D7), described in
  `bench/README.md`. Verify: `cargo xtask bench --icount-only` on both
  architectures, with 64 and 32 MiB giving the same figure; the baseline
  entries go in the next baseline pull request.
- [ ] 4.2 The KVM times of 1.1 again, before and after. Verify: no request waits
  over 5 ms for one cell's memory, but for what D8 names.
