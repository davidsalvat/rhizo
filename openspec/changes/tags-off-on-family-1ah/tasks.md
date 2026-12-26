# Tasks

- [x] 1.1 `X86::takes_tags` in `rhizo-core`, by vendor, family and hypervisor
  bit. Verify: `cargo test -p rhizo-core speculation`.
- [x] 1.2 `init_tags` asks it and the boot line says when tags are off.
  Verify: `every_cpu_runs_on_the_kernel_s_state` checks `CR4.PCIDE` on every
  CPU, and `cargo xtask --arch x86_64 test --only boot`.
