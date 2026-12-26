## ADDED Requirements

### Requirement: Cells run during a transfer
While a `save` or a `load` moves its bytes, the control kernel SHALL keep
running its other cells: none SHALL wait more than 5 ms for a CPU because
of the transfer.

#### Scenario: A whole save beside a waking cell
- **WHEN** a cell that wakes every millisecond runs while another cell with 128 MiB of state is saved whole
- **THEN** its largest wait during the save is at most 5 ms, and the save completes

### Requirement: Transfer rate measured
`cargo xtask bench` SHALL report the rate of a whole `save` and a whole
`load` of an agent with 32 MiB of state, as the host times them, as
`cell.save_mib_s` and `cell.load_mib_s`.

#### Scenario: Both rates in a run
- **WHEN** `cargo xtask bench` runs on a VMM where the control kernel has a network card
- **THEN** its results hold `cell.save_mib_s` and `cell.load_mib_s`, higher being better
