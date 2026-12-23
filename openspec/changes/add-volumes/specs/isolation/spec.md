## ADDED Requirements

### Requirement: Stores from outside are contained
The kernel SHALL check every value it reads from a store before using it
and SHALL refuse, whole and with the reason, a volume that breaks its
format, taking no more memory than the volume sets aside. Whatever a
store holds, the kernel SHALL NOT panic, SHALL NOT reach outside the
volume's region, and SHALL keep other volumes usable.

#### Scenario: Forged store
- **WHEN** any bytes of a store are changed and its checksums made right again
- **THEN** each volume is refused or attaches as a tree whose files hold only blocks of its own region, each block in one file

### Requirement: Volumes of other domains are out of reach
Apart from elapsed time, nothing a cell observes SHALL depend on what
another domain does with volumes the cell does not hold. Data of a
removed file or volume SHALL NOT be readable by any cell.

#### Scenario: Colluders on two volumes
- **WHEN** a receiver fills, lists and reads its volume, once alone and once while a sender in another domain fills, empties and syncs its own as hard as it can
- **THEN** the receiver's output, apart from times, is the same both times

#### Scenario: Reused region
- **WHEN** a volume full of a secret is removed, another of the same size is created, and a cell extends a file in it without writing
- **THEN** the cell reads zeros

### Requirement: One volume cannot take the disk
Requests of one volume SHALL NOT keep those of another from the device:
every volume with requests waiting SHALL get its turn.

#### Scenario: fsync storm
- **WHEN** a cell with 32 threads calls `fsync` without pause on one volume while another cell reads another volume
- **THEN** the second cell's reads all complete
