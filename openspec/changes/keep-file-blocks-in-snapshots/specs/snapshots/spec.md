## ADDED Requirements

### Requirement: File data of a suspended cell
The snapshot of a suspended cell SHALL refer to the data of its files instead
of holding a copy, except for the volumes it owns. A resume SHALL NOT be
refused for want of memory for that data. An exported snapshot SHALL hold the
data, and a cell moved to another domain SHALL share none of it with the
domain it left.

#### Scenario: Resumed beside a full machine
- **WHEN** a cell with a memory limit and 16 MiB of files is suspended, and resumed while a cell without a limit holds all the memory it could take
- **THEN** it runs on with its files, and counts what it counted before

#### Scenario: A copy suspended
- **WHEN** a cell with 16 MiB of files is forked and the copy is suspended
- **THEN** the machine holds the data once, and still once after the copy is resumed

#### Scenario: Saved while suspended
- **WHEN** a suspended cell with files is saved, in one piece or in steps, and the file is loaded
- **THEN** the loaded cell has the same files, and the suspended one is unchanged

#### Scenario: Moved while suspended
- **WHEN** a suspended cell with files moves to another domain and is resumed there
- **THEN** its files are the same, and a write by a cell of the old domain copies nothing for its sake
