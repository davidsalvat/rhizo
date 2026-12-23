# Tasks

Each test is first run without the change, and fails for the reason the
proposal gives; the pull request shows both results.

## 1. Kernel and scheduler

- [x] 1.1 `rhizo-sched`: `Scheduler::held`, and gangs' deadlines without the held ones (D2); `leave_gang` charges each CPU's stint, `join` and `next_wake` skip held gangs (D1, D2); verify `cargo test -p rhizo-sched held` and the in-kernel `cpu_cap_holds_a_gang` with `cargo xtask test --only ktest-smp` on both architectures
- [x] 1.2 `give_back` charges a cell that ended (D3); verify the in-kernel `an_ended_cell_is_charged` with `cargo xtask test --only ktest` on both architectures
- [x] 1.3 `cargo xtask bench --icount-only` on both architectures: no gated count beyond its threshold, the counts of D4 stated in the pull request
