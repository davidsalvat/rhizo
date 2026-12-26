# Tasks

- [x] 1.1 `rhizo-fs`: `Fs::keep_own`, and copies of such files. Verify:
  `cargo test -p rhizo-fs live_view_kept_by_its_owners`.
- [x] 1.2 Kernel: an owner's grant that goes gives it, live or a template, its
  copy. Verify: the in-kernel test `copies_of_an_owner_keep_their_own` on both
  architectures, which fails without it.
- [x] 1.3 The metric `cell.view_end_us`, with its instruction count on both
  architectures. Verify: `cargo xtask bench --icount-only`.
