# Design

## Context

Cells already run three language runtimes: MicroPython (static), CPython
(static, with its standard library in the cell's files) and Node.js
(dynamically linked). Each starts in tens of millions of instructions.
The question here is narrower: can a WebAssembly tool run in a plain
cell, with nothing new in the kernel, and is its start-up and its fork
cheap enough to be worth having?

The test cells (`cells/src/bin`) are `no_std` static Rust programs built
for the kernel's own targets (`x86_64-unknown-none`,
`aarch64-unknown-none-softfloat`) with raw Linux system calls, so the same
binary runs on Rhizo and natively on Linux (the differential check). The
pinned toolchain (`rust-toolchain.toml`, 1.97.0) has no WebAssembly target.

## Decisions

### D1. `wasmi`, an interpreter, as a dependency of `cells`

`wasmi` 2.0.6 runs with `no_std` and `alloc`, interprets (no code
generated at run time, so no writable and executable pages), and
validates modules. It is built with no default features and `validate` only (no
`std`, no `wat`, no SIMD).

Its tree, all permissive and accepted by `cargo deny check` without a
change to `deny.toml`:

| Crate | Version | License |
|---|---|---|
| `wasmi`, `wasmi_core`, `wasmi_ir`, `wasmi_collections` | 2.0.6 | MIT/Apache-2.0 |
| `wasmparser` | 0.228.0 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `spin` | 0.9.9 | MIT |
| `libm` | 0.2.16 | MIT |
| `bitflags` | 2.13.2 (already in the tree) | MIT OR Apache-2.0 |

Rejected: Wasmtime and Wasmer (JIT or AOT: `std`, far more code, and
generated code to put through the write-or-execute rules of `node-jit`);
`wasm3` (C, interpreter, in minimal maintenance); writing an interpreter
(AGENTS rule 10: minimal code).

The dependency is in `cells` only: no kernel or library crate links it,
and only the `wasm` executable uses it (the other test cells do not grow).

### D2. The module from text, assembled at build time

The tool is hand-written WebAssembly text, `cells/wasm/tool.wat`, that
`cells/build.rs` assembles into `OUT_DIR/tool.wasm` with the `wat` crate,
and the cell embeds with `include_bytes!`. `wat` is a build dependency, run
on the host only (`wat`, `wast`, `wasm-encoder`, `leb128fmt`, `bumpalo`,
`memchr`, `unicode-width`: Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR
MIT, MIT OR Apache-2.0, and Unlicense OR MIT for `memchr`).

Rejected: a Rust module for `wasm32-unknown-unknown` (the pinned
toolchain does not have the target; adding it to `rust-toolchain.toml`
makes every developer and CI job download it for one test module); a
committed `.wasm` binary (not built from source); `wasmi`'s own `wat`
feature (needs `std`, and would parse text at every cold start).

A module in the cell's files (one runtime, many plugins) is the natural
next step, and out of scope: embedding is enough to measure the runtime.

### D3. A bump heap over `brk`

`wasmi` needs a global allocator; the test cells had none. The `wasm`
cell's heap hands out blocks from the end of the data segment and grows it
with `brk`, 64 KiB at a time. Freeing gives back only the last block, and
the last block grows in place (`realloc`), which covers how `wasmi` builds
its vectors while it parses and compiles. Natively the cold run calls
`brk` four times: the whole heap stays under 256 KiB. A general allocator
(a free list, or a crate) is code nobody needs for one module.

### D4. Host functions: one system call each

The module imports four functions from `rhizo`: `write(ptr, len)` and
`read(ptr, len)` (descriptors 1 and 0), `yield` (`sched_yield`) and `id`
(`getpid`). `write` and `read` check that `[ptr, ptr + len)` lies in the
module's exported memory and return `-EFAULT` otherwise, so the module
never names the cell's own memory; the session checks both refusals.
Nothing else is given: no files, no clock, no network. WASI is out of
scope.

### D5. Three modes, compiled eagerly

- No argument: instantiate, call `run` (the tool), exit. The cold
  benchmark and the expectation in `PROGRAMS`.
- `wait`: instantiate, print `ready`, yield (where a host freezes a
  template), call `run`. The warm benchmark.
- `session`: call the module's `session`, whose pause is inside the
  module, in the middle of a call (the interpreter's stack live).

The engine compiles every function when the module is created
(`CompilationMode::Eager`), not at its first call (the default,
`LazyTranslation`). Measured under `-icount` on AArch64 before the
session's `-EFAULT` checks were added:

| Mode | `wasm_cold_insns` | `wasm_warm_insns` |
|---|---|---|
| Lazy (default) | 406,916 | 278,978 |
| Eager | 443,231 | 173,336 |

Eager costs 9 % more once and saves 38 % in every copy of a template: in
the fork-many pattern cells are for, the template should hold the
compiled code.

### D6. Tests

On Linux (differential check): `wasm` with an empty standard input
(`PROGRAMS`), with `WASM_REQUEST` on standard input, and `wasm session`.
In the kernel, on both architectures and on 1 and 4 CPUs (new area
`kernel/src/tests/wasm.rs`): the built-in answer with every frame back;
the request written into the cell's standard input by the host; the
session suspended after every scheduling step, exported to bytes, loaded
and resumed, eagerly and lazily, with Linux's whole output; and the
session paused after `ready`, forked twice, frozen and copied twice,
suspended and resumed eagerly and lazily, every copy printing the same
state and then keeping its own id in the module's global and memory
across three yields while its siblings write theirs, every frame back.

A resumed cell may get another process id, so the session reads its id
once and compares the module's state with that, not with a later
`getpid`.

### D7. Metrics

The `bench-cell` kernel prints `rhizo-wasm cold_ns=… warm_ns=…` right
after `rhizo-workload`, measured as `workload.cold_us` is (the same
function now serves both: medians of 7 cold runs to exit and of 7 copies
of a template run to exit). Printing it early keeps it inside the AArch64
runner's time limit, which already cuts the CPython figures there. `xtask`
reads it as `workload.wasm_cold_us` and `workload.wasm_warm_us` (timings)
and, through `COUNTED`, as `workload.wasm_cold_insns` and
`workload.wasm_warm_insns` under `-icount` and in PMU passes. The two
`-icount` metrics get baselines in `ci` and `ci-arm` (gated at +2 %);
the timings get theirs from the first run of `bench.yml` on `main`, as
every timing does. No existing baseline changes.

### D8. Results: it pays off

Retired instructions under `-icount` (`cargo xtask bench --icount-only`;
x86_64 `qemu-microvm`, AArch64 `qemu-virt`). MicroPython and CPython were
built locally from the pinned sources for x86_64 and agree with the `ci`
baseline (MicroPython to 47 instructions, CPython within 0.8 %, as CI
measured it before this change); the AArch64 runner's figures stop before
them, so `ci-arm` has none. CI's runs of this change gave the same
x86_64 figures to the instruction, and 450,592 and 173,344 on AArch64
(within 0.2 % of the local run): those are the `ci-arm` baselines.

| Figure | x86_64 | AArch64 |
|---|---|---|
| `workload.wasm_cold_insns` | 359,411 | 449,965 |
| `workload.wasm_warm_insns` | 119,796 | 173,336 |
| `cell.run_insns` (static `hello`, spawn to exit) | 58,945 | 72,285 |
| `workload.python_cold_insns` (MicroPython) | 28,101,839 | — |
| `workload.python_warm_insns` | 4,601,646 | — |
| `workload.cpython_cold_insns` | 108,618,263 | — |
| `workload.cpython_warm_insns` | 18,989,097 | — |
| `workload.cold_insns` (`libc_warm`) | 35,243,205 | 36,515,454 |
| `workload.warm_insns` | 66,801 | 64,967 |

A WebAssembly tool starts in about 0.36 M instructions on x86_64: 78
times fewer than MicroPython and 300 times fewer than CPython from cold,
and its copies from a template are 38 times cheaper than MicroPython's
and 160 times cheaper than CPython's. Of the cold figure, about 257,000
instructions are the cell's own (counted natively with Valgrind): the
interpreter set up, the module (1,285 bytes) validated, compiled and
instantiated, and the tool's run; the kernel's part is close to
`cell.run_insns`.

The comparison is not like for like, and should not be read as one: the
Python figures run their interpreters' start-up and a demo script that
computes more (primes, word counts over a larger text, JSON) than the
tool's one pass over 142 bytes. What it does show is the fixed cost of
the runtime, which is what a tool or a plugin pays on every call: for
WebAssembly it is about six static `hello` cells, against tens of
millions of instructions for a Python. The costs are the executable's
size (967 KB on x86_64, 1.2 MB on AArch64, against 9 KB for `hello`) and
an interpreter's speed for long computations, which this change does not
measure.

The numbers justify the cell: it is kept, and the implementation is
proposed for merge.

## Risks

- The embedded image grows every `bench-cell` and `ktest` kernel by about
  1 MB. The benchmark guest has 128 MiB and the image is loaded once.
- `wasmi` updates may change the counts; they are gated at +2 % like
  every `-icount` figure, so an update shows up as a reviewed baseline
  change.
