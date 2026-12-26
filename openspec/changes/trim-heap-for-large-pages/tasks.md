# Tasks

- [x] 1.1 `rhizo-mm`: a heap whose pages doubled is due, and `trim_small` (D2, D4); verify `cargo test -p rhizo-mm heap`
- [x] 1.2 The kernel trims when a 2 MiB page is not found (D1, D3), with the in-kernel test `memory_a_cell_filled_comes_back_whole`, which fails without it; verify `cargo xtask test --only ktest` on both architectures
- [x] 1.3 `cargo xtask bench --icount-only` on both architectures: no gated count beyond its threshold
