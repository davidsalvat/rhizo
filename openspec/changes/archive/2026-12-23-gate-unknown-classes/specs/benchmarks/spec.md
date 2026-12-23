## MODIFIED Requirements

### Requirement: Failing timing gate reported
When the benchmark gate fails on main or in the scheduled run, CI SHALL
open an issue, or comment on the open one, naming each failing metric, the
run, the runner (its class, CPU model and what its timings were compared
against), and the commits since the last successful benchmark run on main.
Only that reporting step SHALL have write access to issues.

#### Scenario: Regression on main
- **WHEN** the gate on main fails on `cell.fork_us/rhizo/firecracker`
- **THEN** the timing-gate issue names that metric, the runner's class and CPU model, links the run, and lists the commits since the last green benchmark run

#### Scenario: Runner of an unknown class
- **WHEN** a run on a runner whose class has no baselines is slower than the default baseline on any timing, but within 3 times the slowest known class, and passes every other check
- **THEN** the gate passes, prints `unknown runner class: <model>; timings checked against 3 times the slowest known class`, and no issue is opened or commented on

### Requirement: Unknown runner class
In an environment that holds runner classes, a run whose class has no
baselines SHALL NOT gate its timings against any one class's values: it
SHALL record them in its results and the gate SHALL say so. Its
deterministic metrics, instruction counts and missing metrics SHALL
still be gated. An environment that holds no runner classes SHALL gate
timings against its default baseline.

#### Scenario: Unknown class
- **WHEN** a run's CPU model has no baselines of its own, or its results do not name the runner
- **THEN** its timings are checked only against 3 times the slowest known class and the gate prints `unknown runner class: <model>; timings checked against 3 times the slowest known class` (`not recorded` for the model when the results do not name the runner)

#### Scenario: Other checks of an unknown class
- **WHEN** a run of an unknown class counts more instructions under `-icount` than the default threshold allows, or lacks a metric of the baseline
- **THEN** the gate fails naming that metric

#### Scenario: An environment without classes
- **WHEN** a run under `dedicated`, which holds no runner classes, is slower than its threshold on a timing
- **THEN** the gate fails naming that metric

## ADDED Requirements

### Requirement: Unknown runner class far slower than every known one
For a run whose class has no baselines, the gate SHALL fail each gated
timing name whose values, in the geometric mean over its VMMs, are more
than 3 times the slowest value any known class holds for it (the
default's or a class's, inverted where higher is better).

#### Scenario: Far slower than every known class
- **WHEN** a run of an unknown class takes `cell.suspend_us` more than 3 times the slowest known class's value, in the geometric mean over its VMMs
- **THEN** the gate fails naming `cell.suspend_us`, the run's CPU model and the ratio

#### Scenario: Slower than the default only
- **WHEN** a run of an unknown class takes `cell.fork_us` twice the default on one VMM and the slowest class's value on the others
- **THEN** the gate does not fail on `cell.fork_us`
