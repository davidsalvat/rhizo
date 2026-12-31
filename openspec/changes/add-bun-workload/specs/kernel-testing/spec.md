# kernel-testing

## ADDED Requirements

### Requirement: Bun tests in their own VM
With `RHIZO_BUN` set, `cargo xtask test` SHALL run the Bun tests in a kernel
of their own (step `ktest-bun`). Without it the step SHALL say why it did
not run. It SHALL say so too where Bun is not packed: on AArch64, and on a
host that cannot run x86_64 programs.

#### Scenario: Not asked for
- **WHEN** `RHIZO_BUN` is not set
- **THEN** the step says that the Bun tests did not run and why, and the run passes
