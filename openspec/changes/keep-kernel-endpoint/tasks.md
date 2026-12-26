# Tasks

- [x] 1.1 `rhizo-net`: the kernel's end of a kernel endpoint stays held across a suspension and follows the resumed cell, its waiting requests with it; verify `cargo test -p rhizo-net a_suspended_cell_keeps_its_kernel_endpoint`, failing before
- [x] 1.2 `grant_kernel` replaces an entry whose endpoint the kernel does not serve; in-kernel tests in `kernel/src/tests/modules.rs`, failing before: an agent suspended while an add waits, resumed, and loaded from its file adds a module and a child; a copy of it does so on an endpoint of its own; an agent suspended at any moment of 2000 requests has every answer; verify `cargo xtask test --only ktest` and `--only ktest-smp`
