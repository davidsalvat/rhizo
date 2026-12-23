# Tasks

Each in-kernel test is first run without the change and fails for the
reason the proposal gives; the pull request shows both results.

## 1. The account

- [ ] 1.1 `rhizo-cell` and `rhizo-mm`: `owed`, `OWED`, the release rule, limits and `credit` (D1, D2), and a claim given the free frames (D4). Verify `cargo test -p rhizo-cell -p rhizo-mm` with a property test over takes, copies, unmaps, forks, limits, suspends, resumes, claims and ends, with and without memory left, against a model of frames and their holders: promised memory never exceeds free memory, each count matches the model, and what a cell owes is 0 after a claim once its copies have ended and enough memory nobody was promised is free
- [ ] 1.2 Kernel: `claim` under the allocator's lock, allocation from the promised sum, limits set in the order of D4. Verify the in-kernel `memory_a_copy_still_holds_is_not_set_aside`, `a_cell_that_forks_itself_takes_nothing_set_aside` and `ended_copies_give_the_guarantee_back` with `cargo xtask test --only ktest` on both architectures
- [ ] 1.3 File data a copy still holds is owed. Verify the in-kernel `files_a_copy_still_holds_are_not_set_aside` on both architectures

## 2. Copies, suspend and resume

- [ ] 2.1 Copies on write and their tables from the cell's own part (D3). Verify the in-kernel `a_forked_root_writes_its_pages_beside_a_hog` on both architectures
- [ ] 2.2 Suspend, resume, `Lazy::finish` and `unshare_live` (D5). Verify the in-kernel `a_reserved_root_resumes_beside_a_hog`, lazily and eagerly, on both architectures

## 3. Cost

- [ ] 3.1 `cargo xtask bench --icount-only` on both architectures before and after: `cell.fork_insns`, `cell.cow_fault` and `cell.fork_touch` in the pull request, with a throwaway count of a frame given back and of the end of a cell, for a cell with a limit and one without. No baseline is raised
