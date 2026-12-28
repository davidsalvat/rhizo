## ADDED Requirements

### Requirement: A clock that counts instructions
`cargo xtask test` SHALL run the in-kernel tests that a host's load would
decide on any other clock as the step `ktest-icount`, under QEMU's `-icount`,
on one CPU and on four, with QEMU VMMs only.

#### Scenario: Parts of a run
- **WHEN** CI runs the steps in two parts
- **THEN** `ktest-icount` runs in the second one only

### Requirement: CPU time against the clock
An in-kernel test that needs a share of the time that passes to be a cell's
CPU time, or a cell to stay within a CPU time of tens of milliseconds, SHALL
run in the step `ktest-icount`. On the other clocks the suite SHALL check that
each slice counts, for as much as it used of the cell's quota.

#### Scenario: Time lost between slices
- **WHEN** the kernel loses 2 ms before each slice of a cell that runs alone
- **THEN** the step `ktest-icount` fails, as the cell counts less than 95 % of the time

#### Scenario: A busy host
- **WHEN** the host stops the VM of `ktest` before the first slice of a cell that runs alone
- **THEN** the suite's check that each slice counts passes

### Requirement: Parts of a listing against the clock
An in-kernel test that needs parts of what cells use to end within a time of
the clock, or a listing to fit in one part, SHALL run in the step
`ktest-icount`. On the other clocks the suite SHALL read as many parts as the
listing takes, and check what they show together.

#### Scenario: Stopped within a part
- **WHEN** the host stops the VM of `ktest` until the time of a part is over
- **THEN** the suite reads on where the part says, and checks that all parts show each cell that lives once and no other
