# Proposal

## Why

AArch64 kernels are built for `aarch64-unknown-none-softfloat`, which
compiles with strict alignment: the compiler never emits a load wider than
the alignment it can prove. A little-endian `u64` read from a `&[u8]`
(`u64::from_le_bytes` on eight bytes of a snapshot, an ELF file) therefore
becomes eight byte loads, seven shifts and seven ors, about 22
instructions instead of one load. The performance pass after phase 1 of
`add-cell-hierarchy` (pull request #163) found that decoding a thread's 107
words that way is about half of AArch64's `cell.resume_insns` (5,305 on
`a5cf587`), and the ELF program headers read at every spawn pay the same.

## What Changes

- **Fixed-size records are copied once, then read a word at a time.**
  `rhizo-cell` gains `words::Words<N>`: a copy of an `N`-byte record in an
  8-byte aligned buffer, read with `u64`, `u32` and `u8` at constant
  offsets. On AArch64 the copy is a call, so it is the kernel's `memcpy`
  (unaligned word loads, which normal memory allows, change
  `fast-thread-switch-aarch64`); each field is then one aligned load.
  Elsewhere the copy is inlined and the compiler reads the fields straight
  from the source, as before. Safe code only: no `unsafe`.
- **Where it is used.** `rhizo-snapshot`: a thread's record (856 bytes) in
  `Snapshot::threads`, the first six words of each thread in
  `Snapshot::deadlines`, the cell's state (64 bytes) in `Snapshot::state`
  and a page record (24 bytes) in `Snapshot::page` (and so in `find`).
  `rhizo-cell`: the 48 bytes of each ELF program header every entry is read
  for, in `Image::parse_with`.
- **Results are identical for every input**, malformed ones included: the
  same bytes give the same values and the same errors, at every alignment.
- **Tests.** Property tests: every field read through a copied record
  equals the byte path, for random buffers, at every source offset (so
  every alignment) and length, records past the end refused; an ELF file
  parses to the same image or error at all eight alignments; every field
  of snapshots decoded from random and tampered bytes equals its bytes. The
  hostile-input tests (`hostile_headers_never_panic`,
  `random_bytes_are_refused_or_contained`,
  `tampered_snapshots_are_refused_or_contained`) keep passing.
- **Benchmarks.** No new metric: `cell.resume_insns`,
  `cell.tcp_resume_insns`, `cell.spawn_insns` and `cell.run_insns` (and
  the other resume figures) measure it, on both architectures. Baselines
  go down to CI figures for the metrics that improve.

### Out of scope

- `rhizo-fs`' codec and `rhizo-net`'s socket records: neither crate
  depends on `rhizo-cell`, and what they decode on resume is a few dozen
  words (design D4).
- The ELF file header (read once per spawn, two `u64`s), the snapshot
  checks of `from_bytes` (`check_threads`, import only) and the tree
  section.

## Capabilities

- `snapshots`: resume decodes a thread, the state and page records a word
  at a time, with the same results for every input.
- `cells`: spawn reads an ELF program header's fields a word at a time,
  with the same results for every input.

## Impact

- `crates/rhizo-cell`: new `words` module (`Words<N>`) and its property
  tests; `elf.rs` reads program headers through it (`u32_at` removed).
- `crates/rhizo-snapshot`: `state`, `threads`, `deadlines`, `page` read
  through it; a test that decoded fields equal their bytes.
- `AGENTS.md`: the `rhizo-cell` row names the module.
- `bench/baseline.json`: lower figures only.
