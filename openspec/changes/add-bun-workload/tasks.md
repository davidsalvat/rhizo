# Tasks

## 1. Loader

- [ ] 1.1 Up to 128 segments (D1), with tests of a program of 64, of one too many and of hostile headers; verify `cargo test -p rhizo-cell elf` and that `cell.spawn_insns` stays within its gate on both architectures
- [x] 1.2 Program headers past the first page of the file (D1), with a test that starts such a program; verify `cargo test -p rhizo-abi exec`

## 2. What a compiled program needs

- [ ] 2.1 `madvise` below a cell's first address (D2); verify `cargo test -p rhizo-abi madvise`
- [ ] 2.2 `/proc/self/exe` and `/proc/self/maps` (D3); verify `cargo test -p rhizo-abi proc_self`

## 3. Bun

- [ ] 3.1 `tools::bun`, the packed files and step `ktest-bun` with the settings of D4 (D5): the demo compiled and with the JIT, copies of a warm template with random numbers of their own, `Bun.serve`, and no page of the compiled program writable and executable; verify `RHIZO_BUN=1 cargo xtask test --only ktest-bun` on both architectures
- [ ] 3.2 Metrics beside Node.js's: cold start, fork from a warm template, memory of one cell and of ten copies; verify `RHIZO_BUN=1 cargo xtask bench --workload bun`
- [ ] 3.3 `AGENTS.md`, `bench/README.md` and CI name `RHIZO_BUN`; verify `openspec validate add-bun-workload --strict`
