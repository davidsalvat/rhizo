## ADDED Requirements

### Requirement: Growing volumes and the store
`rhizo volume grow` SHALL raise a volume's size or files while the VM runs, and
`rhizo volume create --max-size` SHALL say how far it can grow.
`rhizo volume ls` SHALL show each volume's size, the largest it can be and,
while the kernel has it attached, what is used of it. `rhizo up --store-size` larger than an existing store SHALL make it
larger, and a smaller one SHALL be refused. A scoped client SHALL be refused a
growth, and the refusal SHALL be audited.

#### Scenario: Grown over a restart
- **WHEN** a volume is grown, filled past its first size, and the VM is stopped and started again
- **THEN** a cell reads all of it and `rhizo volume ls` shows the new size

#### Scenario: Larger store
- **WHEN** `rhizo up` names an existing store of 1 GiB with `--store-size 2G`
- **THEN** its volumes are as they were and there is room for a new one that did not fit before

#### Scenario: Scoped client asks for a growth
- **WHEN** a client of a scoped socket asks to grow a volume
- **THEN** it is refused, the refusal is audited and the volume is as it was

### Requirement: Room of a new volume
Without `--max-size` a volume SHALL be able to grow to four times its size, but
to no more than a quarter of the largest hole in the store, or to its size if
that is more. With `--max-size` it SHALL get that room or be refused. The reply
SHALL say how far it can grow. Its number of files SHALL be able to grow to the
most a volume can have if the largest hole holds two such volumes, and SHALL
stay as made otherwise.

#### Scenario: Two of a size
- **WHEN** a volume of 4 GiB is made in a new store of the default size without `--max-size`, and then another
- **THEN** both are made

#### Scenario: Largest size that does not fit
- **WHEN** a volume is made with a `--max-size` larger than any hole in the store
- **THEN** it is refused and the store is as it was

### Requirement: Warning of a full host
`rhizo up`, `rhizo volume create` and `rhizo volume grow` SHALL warn when what
all volumes of the store may still take is more than its file system has free,
and SHALL go on.

#### Scenario: More than there is
- **WHEN** a volume larger than the free space of the store's file system is made
- **THEN** it is made, and the command says how much is free and how much the volumes may take
