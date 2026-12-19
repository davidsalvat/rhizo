# Tasks

## 1. Measure

- [x] 1.1 `cargo xtask --arch x86_64 bench --icount-only` and `cargo xtask bench --icount-only` on the code before the change, with `cell.idle_bytes` and `cell.suspended_bytes` (design *Context*); verify the figures are recorded in `design.md`

## 2. Cells

- [x] 2.1 `build_stack`: layout before mapping, exactly the pages from the initial stack pointer's to the top, `STACK_ARGS_PAGES` (D1); verify `cargo test -p rhizo-cell` (exact pages for one, two and three pages, refusal with nothing mapped, the property test)

## 3. Kernel

- [x] 3.1 The stack-growth fault under `SHARING` when the cell shares (D3); verify `cargo xtask check`
- [x] 3.2 `deep` cell in `cells/expected.rs`; in-kernel tests of the frames charged at spawn and of a deep stack through fork, template, eager and lazy resume and a load of snapshot bytes (D2, D4); verify `cargo xtask test` and `cargo xtask --arch x86_64 test` (`ktest`, `ktest-smp`, the differential check on Linux), and that the spawn test fails on the code before the change

## 4. Benchmarks

- [x] 4.1 `cargo xtask bench --icount-only --check` on both architectures with no metric over its gate; `bench/baseline.json` lowered to CI figures for the metrics that improve (D5); verify the CI benchmark jobs pass
- [x] 4.2 `openspec validate lazy-cell-stack --strict`; `cargo xtask ci` and `cargo xtask --arch x86_64 ci`
