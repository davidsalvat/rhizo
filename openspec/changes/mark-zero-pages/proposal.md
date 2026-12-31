# Mark the zero pages of a template

## Why

`MADV_DONTNEED` gives zeros since `add-bun-workload` (D8), and for memory a
copy shares the kernel reads it first, to leave it shared if it is zero
already. glibc gives that advice on the whole stack of each thread that ends,
8 MiB. One warm turn of Node.js ends five threads, so it read 40 MiB: 1.4 to
2.1 ms more, 27 to 35 % of `workload.node_warm_us`.

## What changes

- After a cell is frozen into a template, or a template is loaded, the kernel
  looks which of its pages are zero and marks them in their page-table entries,
  2 MiB at a time, while no cell waits for a CPU. A copy has the marks.
- `MADV_DONTNEED` on a marked page does nothing and reads nothing.
- Node's benchmark lets the host run between the freeze and the first copy, as
  a host in service does.
- Two metrics: `cell.thread_end_insns`, counted, and
  `workload.node_advice_bytes`.

What a program sees does not change: memory it gave up reads zero.

x86_64 only. AArch64 has no bit set apart for the mark, and marks nothing.

## Impact

- Specs: `linux-abi`, `benchmarks`.
- Code: `crates/rhizo-mm/src/{paging,cow}.rs`,
  `kernel/src/cell/{host,snapshot/copy}.rs`, `kernel/src/cell/bench/`,
  `xtask/src/{bench,profile}.rs`, `cells/src/bin/advice.rs`.
