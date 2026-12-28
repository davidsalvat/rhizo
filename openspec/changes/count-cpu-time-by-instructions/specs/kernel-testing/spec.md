## ADDED Requirements

### Requirement: CPU time against the clock
An in-kernel test that needs a share of the time that passes to be a cell's
CPU time, or a cell to stay within a CPU time of tens of milliseconds, SHALL
run in a VM whose clock counts instructions (QEMU's `-icount`), where the load
of the host changes nothing. `cargo xtask test` SHALL run those tests as the
step `ktest-icount`, on one CPU, with QEMU VMMs only. On the other clocks the
suite SHALL check that each slice counts, for as much as it used of the cell's
quota.

#### Scenario: Time lost between slices
- **WHEN** the kernel loses 2 ms before each slice of a cell that runs alone
- **THEN** the step `ktest-icount` fails, as the cell counts less than 95 % of the time

#### Scenario: A busy host
- **WHEN** the host stops the VM of `ktest` before the first slice of a cell that runs alone
- **THEN** the suite's check that each slice counts passes

#### Scenario: Parts of a run
- **WHEN** CI runs the steps in two parts
- **THEN** `ktest-icount` runs in the second one only
