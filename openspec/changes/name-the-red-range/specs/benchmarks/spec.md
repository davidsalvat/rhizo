# benchmarks (delta)

## MODIFIED Requirements

### Requirement: Failing timing gate reported
When the benchmark gate fails on main or in the scheduled run, CI SHALL
open an issue, or comment on the open one, naming each failing metric, the
run, and the runner (its class, CPU model and what its timings were compared
against), with the ranges of "Range of a red timing" or, when there are
none, the commits since the last successful benchmark run on main.
Only that reporting step SHALL have write access to issues.

#### Scenario: Regression on main
- **WHEN** the gate on main fails on `cell.fork_us/rhizo/firecracker`, and the last run on that class before it was within the limit
- **THEN** the timing-gate issue names that metric, the runner's class and CPU model, links the run, and lists the merges between the two runs

#### Scenario: Runner of an unknown class
- **WHEN** a run on a runner whose class has no baselines is slower than the default baseline on any timing, but within 3 times the slowest known class, and passes every other check
- **THEN** the gate passes, prints `unknown runner class: <model>; timings checked against 3 times the slowest known class`, and no issue is opened or commented on

## ADDED Requirements

### Requirement: Range of a red timing
For each metric over its limit on main, CI SHALL name the last finished run
on the same runner class that had it within its limit, the first run over it
since, the merges between the two, what the class read (runs before the range
included), and how many runs in between were cancelled or have no results
left. When no such run is known it SHALL say so and name no range.

#### Scenario: Green run of another class in between
- **WHEN** a run on another runner class was green after the class's last run within the limit
- **THEN** the range still begins at the class's own run

#### Scenario: First run on a class
- **WHEN** no earlier finished run on the class is known
- **THEN** the issue says so and lists no merges for that metric

#### Scenario: Results expired
- **WHEN** the results of a run in between are missing or expired
- **THEN** the issue counts it among the runs passed over
