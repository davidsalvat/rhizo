## ADDED Requirements

### Requirement: Copy with shared files metric
`cargo xtask bench` SHALL report `cell.copy_rewrites_files_insns`: the
instructions a copy of a cell takes, both with a memory limit, to be made,
to write again the 4 MiB file it shares with its source, and to end.

#### Scenario: The count is reported
- **WHEN** `cargo xtask bench --icount-only` runs a `bench-cell` kernel
- **THEN** the results contain `cell.copy_rewrites_files_insns`
