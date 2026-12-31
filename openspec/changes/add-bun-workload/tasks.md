# Tasks

## 1. Loader

- [x] 1.1 Up to 128 segments (D1), with tests of a program of 64, of one too many and of hostile headers; verify `cargo test -p rhizo-cell elf` and that `cell.spawn_insns` stays within its gate on both architectures
- [x] 1.2 Program headers past the first page of the file (D1), with a test that starts such a program; verify `cargo test -p rhizo-abi exec`

## 2. What a compiled program needs

- [x] 2.1 `madvise` below a cell's first address (D2); verify `cargo test -p rhizo-abi madvise`
- [x] 2.2 `/proc/self/exe` and `/proc/self/maps` (D3); verify `cargo test -p rhizo-abi proc_self`
- [x] 2.3 `munmap`, `mprotect` and `MAP_FIXED` on part of a 2 MiB page (D6), with a property test against a model of 4 KiB pages and a cell with threads on four CPUs; verify `cargo test -p rhizo-cell parts_of` and `cargo xtask test --only ktest-smp`
- [x] 2.4 The mark on the pages of a file (D7), with a property test over forks, copies, parking, splits, joins and permissions; verify `cargo test -p rhizo-mm cow`, `cargo test -p rhizo-abi files_map_privately` and that the counts of `fork`, `cow_fault`, `spawn`, `track_fault`, `resume` and `workload.dynamic_run_insns` stay level on both architectures
- [x] 2.5 `MADV_DONTNEED` gives zeros on private anonymous memory and refuses the pages of a file, its design and requirement first; verify `cargo test -p rhizo-abi madvise` and `cargo xtask test --only ktest-smp`
- [ ] 2.6 The mark in snapshot version 24, which the change `add-cell-processes` brings; verify `cargo test -p rhizo-snapshot`

## 3. Bun

- [x] 3.1 `tools::bun`, the packed files and step `ktest-bun` with the settings of D4 (D5): the demo compiled and with the JIT, copies of a warm template with random numbers of their own, `Bun.serve`, and no page of the compiled program writable and executable; verify `RHIZO_BUN=1 cargo xtask test --only ktest-bun` on x86_64 (AArch64 is frozen: not run there)
- [x] 3.2 Metrics beside Node.js's: cold start, fork from a warm template, memory of one cell and of ten copies; verify `RHIZO_BUN=1 cargo xtask bench --workload bun`. `bench.yml` does not set `RHIZO_BUN`, as its job has no minutes to spare: they are read by that command, whose figures on machines with KVM go in the pull request, and have no gate
- [x] 3.3 `AGENTS.md`, `bench/README.md` and CI name `RHIZO_BUN`; verify `openspec validate add-bun-workload --strict`
