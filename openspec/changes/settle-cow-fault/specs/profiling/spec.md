## MODIFIED Requirements

### Requirement: System call and copy-on-write metrics
The benchmarks SHALL measure `cell.syscall_ns`, the round trip of one
`getpid` call (a cell making 20,000 calls, minus the same cell making none),
and `cell.cow_fault_ns`, the kernel's time resolving one copy-on-write fault
of a 4 KiB page, accounted alone while a fork of a cell holding 1 MiB
writes every page. The fault SHALL be measured twice in a boot:
`cell.cow_fault_ns` is the second time, with the pages in the CPU's caches,
and `cell.cow_fault_first_ns`, which no gate holds, the first.

#### Scenario: Round trip
- **WHEN** `cargo xtask bench` runs
- **THEN** the results hold `cell.syscall_ns` per VMM and `cell.syscall_insns` under `-icount`

#### Scenario: Both takings of the fault
- **WHEN** `cargo xtask bench` runs
- **THEN** the results hold `cell.cow_fault_ns` and `cell.cow_fault_first_ns` per VMM
