# Tasks: wake-before-freeing

- [x] 1.1 File what an ending cell woke, and wake an idle CPU for it, before
  its memory is freed (D1). Verify: in-kernel test
  `a_cell_woken_by_an_ending_one_runs_at_once` on 4 CPUs, which fails without
  it; `cargo xtask bench --icount-only`.
