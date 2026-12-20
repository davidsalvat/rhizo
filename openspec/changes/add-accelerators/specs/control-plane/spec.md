# Spec Delta

## ADDED Requirements

### Requirement: Accelerator commands
`rhizo` SHALL offer, over control protocol version 6, `up --accelerator SPEC`
(start or connect a broker), `accel ls` (devices, partitions, their
domains, budgets and use), `run --accel DEVICE:RIGHTS` with
`--accel-mem` and `--accel-time`, and `load --bind-accel LABEL=DEVICE`.
Every grant, binding and refusal SHALL be audited.

#### Scenario: Listing devices
- **WHEN** `rhizo up --accelerator fake` runs and a cell is started with `--accel fake:infer --accel-mem 1G`
- **THEN** `rhizo accel ls` shows the fake device bound to that cell's domain with 1 GiB reserved

### Requirement: Granting accelerators from the host
`rhizo grant accel N --to CELL` SHALL give a running cell a handle on
every model of accelerator `N`, reserving what `--accel-mem`,
`--accel-time` and `--accel-sessions` say as `run --accel` does, through
a kind of `grant` that control protocol version 6 alone can say. A
refused accelerator grant, from `grant accel` or `run --accel`, SHALL be
audited as the tree's refusals are.

#### Scenario: Granting an accelerator to a running cell
- **WHEN** the fake device registered with 1 GiB has no handle left and `rhizo grant accel 1 --to N --rights infer --label chat --accel-mem 1G` runs
- **THEN** cell `N` holds `/run/rhizo/accel/chat`, `rhizo accel ls` shows it with 1 GiB reserved, and the grant is audited

#### Scenario: A refused accelerator grant is audited
- **WHEN** `rhizo grant accel` asks for more than the device has left to give
- **THEN** it is refused and `rhizo audit tail --kind tree-denied` shows the refusal and why
