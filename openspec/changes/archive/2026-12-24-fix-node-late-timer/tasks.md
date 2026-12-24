# Tasks

## 1. Reproduce

- [x] 1.1 On main, a 60 ms busy loop right after `demo.js` arms its timer (not committed) stands in for a host 60 ms late; verify `RHIZO_NODE=1 cargo xtask --arch aarch64 test --only ktest-node` and the same on x86_64 fail with `node.rs:87:35: cell 3 printed past its pause`, CI's message

## 2. Fix

- [x] 2.1 `demo.js` repeats its timer in `wait` mode until its copy generation changes; verify `ktest-node` passes on both architectures with the busy loop of 1.1 added to its first turn, and without it
- [x] 2.2 Benchmarks; verify `cargo xtask bench --workload node` before and after: `workload.node_warm_us` and `workload.node_jit_warm_us` do not move
