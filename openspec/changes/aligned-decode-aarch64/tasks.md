# Tasks

## 1. Measure

- [x] 1.1 `cargo xtask bench --icount-only` and `cargo xtask --arch x86_64 bench --icount-only` on the code before the change; verify the figures are recorded in `design.md` (*Context*)
- [x] 1.2 The AArch64 code safe alternatives compile to, read from `--emit asm` (D1); verify the findings are recorded in `design.md`

## 2. Records

- [x] 2.1 `rhizo_cell::words::Words` (D1, D2); verify `cargo test -p rhizo-cell words` (the property tests at every offset and length) and that the AArch64 kernel's `Words::new` is a tail call of `memcpy`
- [x] 2.2 ELF program headers through `Words` (D2); verify `cargo test -p rhizo-cell elf` (`parsing_does_not_depend_on_alignment`, `hostile_headers_never_panic`)
- [x] 2.3 Snapshot state, threads, deadlines and page records through `Words` (D2); verify `cargo test -p rhizo-snapshot` (`decodes_as_bytes` on rich, random and tampered snapshots)

## 3. Benchmarks

- [x] 3.1 `cargo xtask bench --icount-only --check` on both architectures with no metric over its gate (D5); verify the figures are recorded in `design.md`
- [ ] 3.2 `bench/baseline.json` lowered to CI figures for the metrics that improve; verify the CI benchmark jobs pass
- [x] 3.3 `openspec validate aligned-decode-aarch64 --strict`; `cargo xtask ci` and `cargo xtask --arch x86_64 ci`
