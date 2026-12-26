## ADDED Requirements

### Requirement: Volume commands
`rhizo up --store FILE` SHALL give the VM a store, making the file if it
is missing and refusing one another VM uses. `rhizo volume create`, `ls`
and `rm` SHALL make, list and remove volumes while the VM runs; removing
one that a cell holds SHALL be refused.

#### Scenario: Volume life
- **WHEN** a volume is created, granted, removed while held, revoked and removed again
- **THEN** the first removal is refused, the second succeeds, and `rhizo volume ls` no longer shows it

#### Scenario: Store in use
- **WHEN** a second `rhizo up` names the store of a running VM
- **THEN** it is refused before a VM starts

### Requirement: Giving a cell a volume
`rhizo run --volume NAME:PATH[:rw]` SHALL grant the volume before the
cell's first instruction, `rhizo grant volume` SHALL grant it to a
running cell, both read-only unless write is asked for, and
`rhizo load --bind-volume LABEL=NAME[:rw]` SHALL bind it to a loaded cell,
telling the user when the volume changed since the save. A scoped client
SHALL be refused all of them.

#### Scenario: Read-only by default
- **WHEN** a cell is run with `--volume data:/data` and another with `--volume data:/data:rw`
- **THEN** the first cannot write under `/data` and the second can

#### Scenario: Scoped client
- **WHEN** a client of a scoped socket asks to grant a volume to a cell of its subtree
- **THEN** it is refused and the refusal is audited

### Requirement: Volumes in the control protocol
Volume requests, and volumes in `run` and `load`, SHALL be part of a
control protocol version of their own; a request that names a volume
SHALL NOT be sent to a kernel of an earlier version.

#### Scenario: Older kernel
- **WHEN** `rhizo` speaking to a kernel of an earlier protocol version is asked to run a cell with a volume
- **THEN** it reports that the kernel is too old and starts nothing
