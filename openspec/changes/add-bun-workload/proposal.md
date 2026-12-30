# Proposal

## Why

Bun is a second JavaScript runtime agents use, and since 1.5 its
`bun compile` (experimental) turns a script into machine code ahead of time.
`cells/node/demo.js` unchanged, as Linux processes on a loaded x86_64
machine (medians of 21): 33 ms and 28.5 MiB compiled and trimmed, against
134 ms and 56 MiB on Node.js 24. A compiled program has no JIT and, on
Linux, maps no page both writable and executable.

## What Changes

- **The loader takes up to 128 segments**: compiled programs have 23 to 64,
  the kernel took 8. Programs with 8 or fewer are held as before.
- **What a compiled program asks at start**: `madvise` answers `ENOMEM` for
  the addresses below a cell's first one, and `/proc/self/exe` and
  `/proc/self/maps` can be read.
- **Part of a 2 MiB page can be changed or unmapped** (D6): the page is split
  first, where the call was refused.
- **`MADV_DONTNEED` gives zeros** on private anonymous memory (D8), where it
  was ignored.
- **Bun as a test input**: the pinned official 1.5.0 build, behind
  `RHIZO_BUN`, as Node.js is behind `RHIZO_NODE`; step `ktest-bun`; metrics
  beside Node.js's.

### Out of scope

`--no-compile-runtime` (one runtime shared by many programs),
`--aot-order`, builder cells that compile a module, and memory backed on
first touch (design D4: Bun is asked for less memory instead).

## Impact

`crates/rhizo-cell` (`elf.rs`), `crates/rhizo-abi`, `kernel` (feature `bun`, tests, benchmarks), `xtask`, CI. Bun is MIT and
links JavaScriptCore (LGPL-2): it is downloaded for tests, never copied into
the repository or shipped.
