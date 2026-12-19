## ADDED Requirements

### Requirement: Ends and moves among many grants
The cell benchmark SHALL report, among the grants and endpoint sockets of
the host operations among many grants, the median time of killing an
`idle` cell that holds one end of a channel (`cell.crowded_end_us`) and
of moving an `idle` child that holds a handle between two parents of its
domain (`cell.crowded_move_us`), printed with them before the language
runtimes so that the instruction counts of both architectures hold
`cell.crowded_end_insns` and `cell.crowded_move_insns`.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.crowded_end_us` and `cell.crowded_move_us` for that VMM

#### Scenario: Counted on both architectures
- **WHEN** `cargo xtask --arch aarch64 bench --icount-only` and `cargo xtask --arch x86_64 bench --icount-only` run
- **THEN** each result holds `cell.crowded_end_insns` and `cell.crowded_move_insns` on its `-icount` VMM
