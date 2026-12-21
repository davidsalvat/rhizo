# Tasks

## 1. Spec

- [x] 1.1 Proposal, design and delta spec; verify with `openspec validate steady-workload-timings --strict`

## 2. Memory probe

- [x] 2.1 `runner.mem_latency_ns` measured on the host (D2) and shown in the `bench-runner` annotation; verify `cargo test -p xtask mem_latency` and `cargo xtask check`
- [x] 2.2 `bench/README.md` describes it; verify `cargo xtask check`
- [ ] 2.3 Ten runs on main per class: the correlation table of D4 per name and class in issue #259; verify the numbers against each run's `bench-results` artifact
- [ ] 2.4 Propose the scaled gates for the names that qualify (D4), or remove the probe; verify `openspec validate --strict` on that change

## 3. Cloud Hypervisor turn stalls

- [x] 3.1 The laptop line's stall figures and their breakdown metrics (D3); verify `cargo test -p xtask laptop_line` and `cargo xtask --arch x86_64 bench --workload laptop` under QEMU
- [x] 3.2 `bench/README.md` describes them; verify `cargo xtask check`
- [x] 3.3a `breakdown.chat.channel_us` and `breakdown.chat.agent_us` (D5), described in `bench/README.md`; verify `cargo test -p xtask a_chat_turn_splits` and `cargo xtask check`
- [ ] 3.3 The stalled phases on Cloud Hypervisor over ten runs on main, with their late waits, in issue #259; verify against the runs' `bench-results` artifacts
- [ ] 3.4 If the waits end late: a kernel change that fixes the wait, with a test that fails before it; else the numbers that rule it out in issue #259
