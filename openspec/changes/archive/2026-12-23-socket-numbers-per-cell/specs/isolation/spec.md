## ADDED Requirements

### Requirement: Socket numbers are the cell's own
The inode number a cell reads for a socket (`fstat`, `newfstatat`,
`statx`) SHALL NOT depend on the sockets of other cells. It SHALL be the
same through every duplicate of the descriptor and after a resume, and
differ between two open sockets of the cell.

#### Scenario: Sockets of another domain
- **WHEN** a cell opens two sockets and reads the number of each with `fstat` and `statx`, once alone and once while a cell of another domain opens sockets and keeps them, before the first or between the two
- **THEN** it reads the same numbers both times

#### Scenario: Duplicate
- **WHEN** a cell duplicates a socket's descriptor
- **THEN** both descriptors report one number, and another socket of the cell reports another
