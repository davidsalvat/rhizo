## ADDED Requirements

### Requirement: Host operations among many grants
The cell benchmark SHALL report the median time of four host operations
on an `idle` cell holding a cell handle and a channel end while 4,000
grants it has nothing to do with exist: forking it into one copy
(`cell.crowded_fork_us`), killing that copy (`cell.crowded_kill_us`),
suspending it (`cell.crowded_suspend_us`) and resuming it lazily
(`cell.crowded_resume_us`).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain the four `cell.crowded_*_us` metrics for that VMM

### Requirement: Crowded host operations counted on both architectures
The cell benchmark SHALL print the four host operations among many grants
before the language runtimes, so that the instruction counts of both
architectures, the AArch64 job's included, hold them.

#### Scenario: Counted on both architectures
- **WHEN** `cargo xtask --arch aarch64 bench --icount-only` and `cargo xtask --arch x86_64 bench --icount-only` run
- **THEN** each result holds `cell.crowded_fork_insns`, `cell.crowded_kill_insns`, `cell.crowded_suspend_insns` and `cell.crowded_resume_insns` on its `-icount` VMM
