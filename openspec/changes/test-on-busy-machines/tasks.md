# Tasks

- [x] 1.1 The two tests. Verify: beside six busy loops on machines with KVM,
  `rare_bus_locks_cost_a_cell_little` passes 40 times in a row, and fails at
  once with a kernel that makes a rare lock rest and with one that ends its
  turn, on a CPU that reports bus locks; `ktest` passes.
- [ ] 1.2 The nightly job. Verify: actionlint passes, and a night's run on main
  has the job `busy` green on 1 and on 4 CPUs.
