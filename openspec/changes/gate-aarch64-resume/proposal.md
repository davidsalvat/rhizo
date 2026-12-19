# Proposal

## Why

`aligned-decode-aarch64` halved the instructions of a lazy resume on
AArch64 (`cell.resume_insns` 5,305 to 2,671, `cell.tcp_resume_insns`
51,707 to 45,481, its design), but no CI job gates those figures: the
AArch64 instruction-count job (`icount-aarch64`, environment `ci-arm`)
does not measure them, so a regression would go unnoticed.

The reason is the order of the `bench-cell` kernel's figures, not the
runner. `cargo xtask bench --icount-only` runs each kernel once with a
60 s limit (`RUN_TIMEOUT`) and keeps what it printed before then. Under
emulation on the ARM runner the AArch64 run spends that time in the
language runtimes (MicroPython, CPython, the agent's turns), which come
right after `rhizo-wasm`; the loopback (`rhizo-net`) and snapshot
(`rhizo-snapshot`) lines come after them and are never printed. Nothing
the job needs is missing on the runner: the same lines print in about a
second of emulated time when the runtimes are not packed. Earlier changes
met the same limit by printing a new cheap figure early
(`rhizo-shares`, `rhizo-wasm`); `ci-arm` holds only the figures printed
before the runtimes.

## What Changes

- The `bench-cell` kernel prints `rhizo-net` and `rhizo-snapshot` right
  after `rhizo-wasm`, before the language runtimes. Their code and the
  other lines are unchanged.
- `bench/baseline.json` gains `ci-arm` entries for the counts that now
  reach the AArch64 job and that `ci` gates on x86_64:
  `cell.pipe_rtt_insns`, `cell.loopback_rtt_insns`,
  `cell.tcp_resume_insns`, `cell.suspend_insns`, `cell.resume_insns`,
  `cell.resume_eager_insns` and `cell.resume_touch_insns` on
  `qemu-virt-icount`, from this change's CI run. No existing entry
  changes.
- `bench/README.md` says why the AArch64 job measures only the figures
  printed before the runtimes.

## Alternatives that lost

- A longer time limit for the AArch64 `-icount` run: the run would go
  through CPython, the agent and two more counter passes of every
  benchmark, minutes of emulation per pull request, to gate two lines
  that take about a second.
- Gating only `cell.resume_insns` and `cell.tcp_resume_insns`: the other
  counts of the same two lines come for free, and `ci` already gates them
  on x86_64.

## Out of scope

- The figures still printed after the runtimes (threads, files, the
  system call, the dynamic program), which stay ungated on AArch64.
- Any change to what the benchmarks measure or how.

## Capabilities

- `benchmarks`: the AArch64 instruction gate includes the loopback and
  snapshot counts (ADDED requirement "AArch64 resume figures in the CI gate").

## Impact

- `kernel/src/cell/bench.rs` (order of the printed lines).
- `bench/baseline.json` (`ci-arm`, new entries only), `bench/README.md`.
- CI time: none expected; the AArch64 run already ends at its 60 s
  limit, and the two lines replace part of the runtimes' work inside it.
