# Proposal

## Why

Agents load tools and plugins written by others. WebAssembly is the common
format for that: a module is small, portable, and reaches the world only
through the functions its host gives it. Rhizo runs CPython, MicroPython
and Node.js in cells, each tens of millions of instructions to start. A
tool that only needs to compute (parse, count, transform) should not pay
for a whole language runtime, and should still get what cells give:
isolation, fork from a template, suspend and resume.

This change checks whether that works with no kernel change, and measures
whether it pays off: a WebAssembly interpreter linked into an ordinary
static cell, running a small tool.

## What Changes

- **A `wasm` cell.** A `no_std` static Rust program in `cells/src/bin`,
  like the other test cells, that embeds the `wasmi` interpreter
  (MIT/Apache-2.0, `no_std` with `alloc`). It validates and instantiates
  one module, gives it four host functions (`write` to standard output,
  `read` from standard input, `yield`, `id`), each one Linux system call,
  and calls one of its exports. Its heap is a bump allocator over `brk`.
- **A small tool module, built from source in the repository.**
  `cells/wasm/tool.wat`, assembled at build time by `cells/build.rs` with
  the `wat` crate (a build dependency only): `run` reads a request from
  standard input (a built-in one when that is empty) and prints its words,
  lines, longest word and a digest; `session` keeps state in the module's
  globals and memory across a pause where a host forks or suspends it.
- **Same behavior as Linux.** The cell's outputs are in
  `cells/expected.rs` and checked natively on a Linux host (the
  differential check), with and without input, and in a session.
- **In-kernel tests on both architectures**, on 1 and 4 CPUs: the tool's
  answers (built-in request, and a request written into the cell's
  standard input), frames all returned; the session suspended after every
  scheduling step and resumed from its snapshot's bytes, eagerly and
  lazily, printing Linux's output; the session paused, forked, frozen as a
  template and copied, suspended and resumed, every copy continuing the
  module's state and keeping its own writes.
- **Benchmarks.** `workload.wasm_cold_us` (the cell started from its
  executable and run to its exit: interpreter, module validated, compiled
  and instantiated, answer) and `workload.wasm_warm_us` (a copy of a
  template frozen once the module is instantiated, run to its exit), in
  every `bench-cell` run, hence `workload.wasm_cold_insns` and
  `workload.wasm_warm_insns` under `-icount` on both architectures, gated
  with new baselines in `ci` and `ci-arm`.

### Out of scope

- Loading modules from the cell's files, several modules, WASI, or a
  component model: one module embedded in the executable is enough to
  measure the runtime.
- A JIT or AOT compiler (Wasmtime, Wasmer): they generate code, need
  `std` and far more code; the interpreter is the conservative choice.
- Any kernel change: the cell is an ordinary static program.

## Capabilities

- `workloads`: a WebAssembly tool runs in a cell, as on Linux, and its
  state survives forks, templates, suspends and resumes.
- `benchmarks`: WebAssembly cold and warm metrics.

## Impact

- `cells/Cargo.toml`: `wasmi` (dependency), `wat` (build dependency);
  `Cargo.lock`. `cells/build.rs`, `cells/wasm/tool.wat`,
  `cells/src/bin/wasm.rs`, `cells/expected.rs`.
- `kernel/src/tests/wasm.rs` (new area), `kernel/src/tests.rs`;
  `kernel/src/cell/bench.rs`, `kernel/src/cell/bench/workloads.rs`.
- `xtask/src/differential.rs`, `xtask/src/profile.rs`, `xtask/src/bench.rs`.
- `bench/README.md`, `bench/baseline.json` (two new `-icount` metrics per
  architecture; no existing baseline changes). `AGENTS.md` code map
  (`cells` row).
