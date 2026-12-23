# Tasks

## 0. Design

- [x] 0.1 Proposal, design and delta specs; verify `openspec validate cow-small-pages --strict`

## 1. Split on write (library)

- [x] 1.1 `rhizo-mm`: `Frames::split` and `Frames::is_shared_beyond` (defaults keep today's behavior), the split of a shared 2 MiB page on a write fault, 4 KiB parts written in place by a hierarchy left alone, a page promoted back by a copy past K parts (D1, D2, D5); `Frames::free_many`; `Metered` forwards `split` and `is_shared_beyond`; verify `cargo test -p rhizo-mm` (split, reference counts, teardown, fork of a split range, park and unpark, a held part, promotion and its refusal, the model with 2 MiB pages) and `cargo test -p rhizo-cell`
- [x] 1.2 `rhizo-cell`: a 2 MiB piece holding an emptied table of 4 KiB entries is mapped with 4 KiB pages (D3); verify `cargo test -p rhizo-cell emptied_small_table_maps_small_pages`

## 2. Kernel

- [x] 2.1 `kernel/src/cell/frames.rs`: counts of split pages (D2); verify the in-kernel `copy_writing_one_byte_of_a_large_page_takes_one_page` on both architectures and `cargo xtask ci` on both

## 3. Benchmarks

- [x] 3.1 `cell.large_write_bytes` (D6) with its baseline, the figures the change moves rebased with their justification; verify `cargo xtask bench --icount-only --check` on both architectures

## 4. Comparison

- [x] 4.1 Run the `compare` workflow on the change and update `docs/comparison.md` with the run (its id, commit and runner class; wins and losses); verify the host memory per instance at 100 copies is read from the run's artifact
