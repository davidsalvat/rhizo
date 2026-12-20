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
- **WHEN** a run on a runner whose class has no baselines is slower than the default baseline on any timing, and passes every other check
- **THEN** the gate passes, prints `unknown runner class: <model>; timings recorded, not gated`, and no issue is opened or commented on

### Requirement: Unknown runner class
In an environment that holds runner classes, a run whose class has no
baselines SHALL NOT gate its timings: it SHALL record them in its results
and the gate SHALL say so. Its deterministic metrics, instruction counts
and missing metrics SHALL still be gated. An environment that holds no
runner classes SHALL gate timings against its default baseline.

#### Scenario: Unknown class
- **WHEN** a run's CPU model has no baselines of its own, or its results do not name the runner
- **THEN** its timings are not gated and the gate prints `unknown runner class: <model>; timings recorded, not gated` (`not recorded` for the model when the results do not name the runner)

#### Scenario: Other checks of an unknown class
- **WHEN** a run of an unknown class counts more instructions under `-icount` than the default threshold allows, or lacks a metric of the baseline
- **THEN** the gate fails naming that metric

#### Scenario: An environment without classes
- **WHEN** a run under `dedicated`, which holds no runner classes, is slower than its threshold on a timing
- **THEN** the gate fails naming that metric

## ADDED Requirements

### Requirement: Learned timing gates per runner class
A known runner class MAY hold a gate per metric name
(`class_gates.<env>.<class>.<name>`, a percentage). For each such name
not in `ungated`, the gate SHALL take the geometric mean, over the VMMs
that both the run and the class measured, of the run's value divided by
the class's (the inverse where higher is better), and SHALL fail when it
is more than that percentage worse. The per-metric timing threshold SHALL
still apply.

#### Scenario: A regression across the VMMs
- **WHEN** class `z` holds a 6 % gate for `cell.fork_us` and a run on `z` measures it 10 % slower than `z`'s values on every VMM
- **THEN** the gate fails naming `cell.fork_us` and runner class `z`

#### Scenario: Noise on one VMM
- **WHEN** the same run measures it 10 % slower on one of three VMMs and as fast as `z` on the others
- **THEN** that gate passes (3.2 % worse over the VMMs)

### Requirement: Valid learned gates
The check SHALL fail on a learned gate whose metric name the class holds
no timing of, or whose value is not a percentage below the environment's
timing threshold.

#### Scenario: An invalid gate
- **WHEN** class `z` holds a gate of 150 % under `ci`, or a gate for a metric it has no timing of
- **THEN** `cargo xtask bench --check` fails naming that gate

### Requirement: Learning a runner class
`cargo xtask bench --env <env> --learn-class <c>` SHALL replace a class
with what it learns from at least five runs on it (one `--from` each):
the median over the runs of each default timing that no run measured
worse than that median by more than the timing threshold, and per gated
metric name a gate of twice the spread of its geometric mean ratio over
the runs, at least 5 %, rounded up, kept only below that threshold.

#### Scenario: Learning a class
- **WHEN** `cargo xtask bench --env ci --learn-class c` runs with five `--from` runs measured on class `c`
- **THEN** `classes.ci.c` holds the medians of those runs' timings that `environments.ci` has, and `class_gates.ci.c` the learned gates, replacing what the class held

#### Scenario: A timing too noisy for its class
- **WHEN** one of those runs measured a timing more than the `ci` timing threshold worse than the median of the runs
- **THEN** `classes.ci.c` leaves that timing out, and the class's runs are gated on it against `environments.ci`

#### Scenario: Learning from too few runs or another class
- **WHEN** it runs with four runs, or with a run measured on another class
- **THEN** it fails and the baseline file is unchanged
