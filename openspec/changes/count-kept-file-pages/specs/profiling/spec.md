## ADDED Requirements

### Requirement: The start of a dynamic program is counted
The benchmarks SHALL count, under `-icount`, the instructions of one start
to its end of a dynamically linked program from published files whose
pages are kept already, and gate the count: `cell.dynamic_start_insns`.

#### Scenario: Pages found
- **WHEN** the benchmarks run under `-icount` on either architecture
- **THEN** the results hold `cell.dynamic_start_insns`, the same in two runs of one kernel, and a start that loads its file pages again raises it
