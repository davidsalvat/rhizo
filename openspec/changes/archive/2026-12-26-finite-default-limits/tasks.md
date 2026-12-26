# Tasks

- [x] 1.1 The boot option and the rule where a cell without a memory limit
  takes a page or kernel memory (D2, D8). Verify with host tests of the meter
  and with in-kernel tests that fail before: one cell, then two, take all
  they can and a new cell runs; without the option nothing changes; a cell
  with a limit still gets all of it; a cell is not refused because a
  balloon report has blocks out, for a page or for kernel memory. The
  benchmarks run with the rule on. `track_fault` on AArch64 has almost no
  margin left (276 of 276.42) and #497 changes the same path: whichever comes
  second is measured on the merged tree, with no change of the baseline.
- [x] 1.2 Copying a shared page goes through the rule, by what the cell
  copied, and unmapping one that others hold credits nothing (D3). Verify
  in-kernel, with tests that fail without each part: the source and its
  copies each write some of what they share, and a hostile copy trades what
  it shares for new memory; both leave room for a new cell.
- [x] 1.3 Restoring goes round the rule (D4, D5). Verify in-kernel: at the
  most it may hold, a cell is suspended, resumed and forked with every page
  as before; a cell resumed with more than the rule allows reads all its pages
  and is refused more. (Loading it from a file is checked in 2.1: the kernel's
  own tests have no files of the host.)
- [x] 1.4 File data a cell without a memory limit shares with others (D3):
  what it deletes counts as given back only when no other holds it, and what
  it copies by writing counts. Verify with a hostile copy that trades a
  shared file for a new one, and one that writes the shared file again: a
  sixteenth is left. Before 2.1.
- [x] 2.1 `rhizo up` turns the rule on, `--unlimited` leaves it off, prints it
  and records it; `rhizo ps --tree` shows the default (D6). Verify with host
  tests of the options and of what is printed, and the `control` step, which
  also loads a file whose cell holds more than the rule allows in that VM.
  The same pull request takes away the limit of three quarters of the free
  memory that a module's load gets (#625, `install` in `cli/src/build.rs`):
  it is set aside at once, so a cell without a limit that holds more than
  three quarters of what was free could take no page while a load runs, and a
  page fault would end it. Verify that such a cell goes on through a load.
- [x] 2.2 The audit record of a cell ended for want of memory gives the
  reason, through the screen filter and to host readers only, and `rhizo
  run` prints it with `--mem` (D6). Verify in the `control`
  step, for the rule and for a full machine.
- [x] 3.1 The demo, `docs/demo.md`, the README's commands and the `control`,
  `ktest-node` and `ktest-packages` programs run with the rule on (D11). Name
  in the pull request any that had to change.
- [x] 3.2 No gated count worse than the gate allows (D9). Verify with
  `cargo xtask bench --icount-only` on both architectures; the joined run in CI
  gates them.
