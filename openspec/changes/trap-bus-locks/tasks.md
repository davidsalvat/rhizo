# Tasks

- [x] 1.1 The trap on every CPU that has it, and its answer (D1 to D3). Verify:
  the host tests of `rhizo_cell::rests`, `bus_locks_of_cells_are_trapped`,
  `rare_bus_locks_cost_a_cell_little` and `every_cpu_runs_on_the_kernel_s_state`
  on x86_64 with 1 and 4 CPUs, under emulation and on KVM on a CPU with the
  trap and on one without; `syscall`, `switch` and `spawn` counts level.
