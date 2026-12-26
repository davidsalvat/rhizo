# kernel-testing

## ADDED Requirements

### Requirement: Bun tests in their own VM
With `RHIZO_BUN` set, `cargo xtask test` SHALL run the Bun tests in a kernel
of their own (step `ktest-bun`). Without it the step SHALL say why it did
not run. Where the host cannot compile for the cells' architecture, the
tests of the compiled program SHALL say that they did not run.

#### Scenario: Not asked for
- **WHEN** `RHIZO_BUN` is not set
- **THEN** the step says that the Bun tests did not run and why, and the run passes
