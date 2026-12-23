## ADDED Requirements

### Requirement: Volumes in snapshots
A snapshot (format version 23) SHALL record each volume its cell holds
(label, rights, mount point, volume identity and commit), its open files
there and the waits of its threads on it, and never the volume's
contents. Resumed by the boot that took it, a cell SHALL find its
volumes and open files as they were, files removed while open included,
unless its grant was revoked meanwhile.

#### Scenario: Suspended with files open
- **WHEN** a cell with a file of a volume open at some offset, another open and removed, and a thread in `fsync` is suspended and resumed
- **THEN** it reads on from the same offset, reads the removed file, and `fsync` returns 0 once its changes are durable

### Requirement: Saved cells and their volumes
Saving a cell that holds a volume SHALL first make the volume's changes
durable. A cell loaded from bytes SHALL hold no volume unless the host
binds one to its label, with at most the rights recorded; the binding
SHALL be refused if the volume is not the one recorded or is older than
the record.

#### Scenario: Loaded in another VM
- **WHEN** a cell with a file of a volume open is saved, the VM is stopped and started, and the cell is loaded with the volume bound and resumed
- **THEN** it reads on from the same offset of the same file

#### Scenario: Loaded without its volume
- **WHEN** the same file is loaded with no binding
- **THEN** the mount point is an empty directory and the open descriptor fails with `EIO`

#### Scenario: An older volume
- **WHEN** the store is replaced with a copy made before the save and the volume is bound
- **THEN** the load is refused, naming the volume
