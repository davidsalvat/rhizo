# Tasks

## 1. The cell

- [x] 1.1 `wasmi` (no default features, `validate`) in `cells`, `wat` as its build dependency; `cargo deny check` accepts both (D1, D2); verify `cargo deny check` and `cargo xtask check`
- [x] 1.2 `cells/wasm/tool.wat` assembled by `cells/build.rs`; `cells/src/bin/wasm.rs` with its heap, host functions and modes (D2 to D5); verify both architectures build, and the x86_64 build runs natively on Linux (`wasm`, `wasm wait`, `wasm session`, a request on standard input)
- [x] 1.3 Expectations in `cells/expected.rs` and the differential check of `wasm` with input and `wasm session`; verify `cargo xtask --arch x86_64 test` (the differential check on Linux)

## 2. Kernel tests

- [x] 2.1 `kernel/src/tests/wasm.rs`: answers, input, suspend after every step, forks and copies (D6); verify `cargo xtask test --only ktest`, `cargo xtask test --only ktest-smp` and `cargo xtask --arch x86_64 test`

## 3. Benchmarks

- [x] 3.1 `rhizo-wasm` line of the `bench-cell` kernel, `workload.wasm_*` metrics (timing and `-icount`), `bench/README.md` (D7); verify `cargo xtask bench --icount-only --env ci-arm --check` and `cargo xtask --arch x86_64 bench --icount-only --env ci --check` with no existing metric over its gate
- [x] 3.2 New baselines for `workload.wasm_cold_insns` and `workload.wasm_warm_insns` in `ci` and `ci-arm`; the figures against CPython and MicroPython in `design.md` (D8); verify the CI instruction-count jobs pass
- [x] 3.3 `openspec validate add-wasm-cell --strict`; `cargo xtask ci` and `cargo xtask --arch x86_64 ci`
