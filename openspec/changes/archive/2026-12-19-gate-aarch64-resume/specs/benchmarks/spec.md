## ADDED Requirements

### Requirement: AArch64 resume figures in the CI gate
The AArch64 instruction-count CI job SHALL measure and gate, in `ci-arm`,
the loopback counts (`cell.pipe_rtt_insns`, `cell.loopback_rtt_insns`,
`cell.tcp_resume_insns`) and the snapshot counts (`cell.suspend_insns`,
`cell.resume_insns`, `cell.resume_eager_insns`,
`cell.resume_touch_insns`). The `bench-cell` kernel SHALL print them
before the language runtimes' figures, which the run's time limit cuts
off under emulation.

#### Scenario: Resume figures measured with the runtimes packed
- **WHEN** the AArch64 instruction-count CI job runs, with MicroPython and CPython in the kernel
- **THEN** its results hold `cell.resume_insns` and `cell.tcp_resume_insns` on `qemu-virt-icount`

#### Scenario: Resume regression on AArch64
- **WHEN** a pull request makes a lazy resume take more than 2 % more instructions on AArch64
- **THEN** the AArch64 instruction-count CI job fails naming `cell.resume_insns/rhizo/qemu-virt-icount`
