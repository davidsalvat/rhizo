## ADDED Requirements

### Requirement: WebAssembly workload metrics
`cargo xtask bench` SHALL report the time for the `wasm` cell to answer
its built-in request started cold from its executable
(`workload.wasm_cold_us`) and from a copy of a template frozen once its
module is instantiated (`workload.wasm_warm_us`), for every VMM that
measures cells, and both in instructions under `-icount` on both
architectures, gated in `ci` and `ci-arm`.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench --icount-only` runs on either architecture
- **THEN** the results contain `workload.wasm_cold_insns` and `workload.wasm_warm_insns` for guest `rhizo` on the `-icount` VMM
