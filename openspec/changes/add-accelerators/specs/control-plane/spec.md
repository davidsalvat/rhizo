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

### Requirement: Loading model sessions
`rhizo load FILE --bind-accel LABEL=ACCELERATOR` SHALL give the loaded
cell, when it is resumed, a handle with right `infer` on every model of
that accelerator under `LABEL`, reserving what the `--accel-*` options
say, and put back on it the model sessions its snapshot recorded under
`LABEL`, through a list at the end of control protocol version 6's
`load` that version 5 cannot say. Every binding SHALL be audited.

#### Scenario: Sessions loaded into another VM
- **WHEN** a cell whose session on the fake took a context with `--accel-kv 64M` is saved, `rhizo down` and `rhizo up --accelerator fake` run, and its file is loaded with `--bind-accel chat=fake --accel-kv 64M` and resumed
- **THEN** its next tokens are those of a cell never saved, `rhizo audit tail --kind granted` shows the binding, and the control kernel says at its power off that it prefilled no token again

#### Scenario: A label with no session
- **WHEN** a file is loaded with `--bind-accel` under a label its snapshot records no model session under, or naming an accelerator not registered
- **THEN** the load is refused with the reason before any byte moves

#### Scenario: A binding refused at the resume
- **WHEN** an accelerator refuses one of a loaded cell's handles when it is resumed
- **THEN** the cell is suspended again, holding none of them, and the reply says why

### Requirement: KV kept in snapshots
`--accel-kv SIZE` on `run`, `grant accel` and `load` (default 0) SHALL
be the memory of the cell its sessions' KV may take in its snapshots;
`rhizo up --accelerator fake` SHALL register 1 GiB of it.

#### Scenario: KV asked for
- **WHEN** a cell is started with `--accel fake:infer --accel-kv 64M`, its session takes a context and the cell is saved
- **THEN** the file holds the session's KV, which a load of it imports instead of prefilling
