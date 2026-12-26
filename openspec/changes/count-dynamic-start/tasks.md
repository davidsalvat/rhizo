# Tasks

- [x] 1. The count, printed before the runtimes. Verify: a host test of
  `xtask` reads it, and both instruction count jobs of CI report it.
- [x] 2. The figures printed after it are level with main, and nothing of
  this one stays while they are taken. Verify: free memory before and after it
  in one run of the benchmarks, and the instruction count jobs, gate included.
- [ ] 3. Its baseline key for both architectures, when the coordinator frees
  `bench/baseline.json`. Verify: `cargo xtask bench --icount-only --check`
  compares it.
