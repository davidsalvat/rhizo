# Tasks

Each in-kernel test is first run without the change and fails for the
reason the proposal gives; the pull request shows both results.

## 1. The account

- [ ] 1.1 `rhizo-cell` and `rhizo-mm`: the pot, the steps of D2 and the count of a fork (D1). Verify `cargo test -p rhizo-cell -p rhizo-mm` with a property test over real page tables, against a model of frames and their holders: two domains that both fork, write, unmap and end their copies, host forks and forks from within, 2 MiB pages, limits changed, suspends and resumes, and a neighbour that takes all it may. After every step `RESERVE` is at most the free frames, counts and pots match the model, each subtree is within its limit, and nothing within a limit is refused
- [ ] 1.2 Kernel: `RESERVE` changed with the frames under the allocator's lock, admission included (D5). Verify the in-kernel `reserved_cells_take_large_pages_at_once` on 4 CPUs with `cargo xtask test --only ktest-smp` on both architectures

## 2. Forks and templates

- [ ] 2.1 Forks by the host and by cells, the refusal of D4, writes and unmaps through the pot (D2). Verify the in-kernel `memory_a_copy_still_holds_is_not_set_aside`, `a_cell_that_forks_itself_stays_within_its_limit`, `ended_forks_give_the_guarantee_back`, `a_child_too_small_is_refused` and `a_family_writes_its_pages_beside_a_hog` with `cargo xtask test --only ktest` on both architectures
- [ ] 2.2 Templates' pages are the host's (D3). Verify the in-kernel `a_limited_copy_counts_what_it_writes` on both architectures, and `cargo xtask test --only ktest-packages` in CI for the Python and numpy modules
- [ ] 2.3 Suspend, resume, `Lazy::finish`, `unshare_live` and the KV index's pot (D6, D2). Verify the in-kernel `a_reserved_root_resumes_beside_a_hog`, lazily and eagerly, on both architectures

## 3. File data

- [ ] 3.1 File blocks a copy holds go through the pot (D7). Verify the in-kernel `files_a_copy_still_holds_are_not_set_aside` and `a_cell_that_never_forks_is_never_refused` on both architectures

## 4. Cost

- [ ] 4.1 `cargo xtask bench --icount-only` on both architectures before and after, with `cell.fork_insns`, `cell.cow_fault` and `cell.fork_touch` in the pull request, and throwaway counts, with a limit and without, of a frame given back, a fork, the end of a cell and `freeze`. No baseline is raised
