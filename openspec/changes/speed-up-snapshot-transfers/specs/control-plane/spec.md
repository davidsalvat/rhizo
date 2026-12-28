## ADDED Requirements

### Requirement: Cells run during a transfer
A `save` or a `load` SHALL move its bytes in parts. Between two parts the
control kernel SHALL answer other requests and run its other cells. Parts
and requests together SHALL take at most 2 ms (and the part or request at
hand) before cells that want the CPU have a slice. While other CPUs run
every ready cell, the parts SHALL go on without that limit, and those CPUs
SHALL NOT stop for them. A save's file SHALL be
the cell as it was when its transfer started.

#### Scenario: The operator answered during a save
- **WHEN** a suspended cell is saved to a host that reads nothing yet, and the operator asks for `list`, kills a cell, and resumes, forks and kills the saved cell
- **THEN** each is answered before the save, and the file, once the host reads it, loads

#### Scenario: A transfer beside a cell on another CPU
- **WHEN** a VM has 2 CPUs, its only ready cell computes, and a transfer moves
- **THEN** the cell and the transfer have the CPUs at the same time, and requests still have their turns

### Requirement: Loads checked at their end
A load SHALL check again at its end the scope that asked, its parent and
its bound cells, and keep nothing if one of them ended. At most 4
transfers SHALL wait while one moves, one per scope at most, the
operator's first; a transfer past that SHALL be refused at once.

#### Scenario: A load whose parent ended
- **WHEN** a load under a parent waits for its host, and the parent is killed before its bytes come
- **THEN** the load is refused, and the memory cells may take is what it was before the load

### Requirement: Loads read in parts
Once the bytes of a load came, the control kernel SHALL read the file in
parts, at the pace of a transfer's parts, before it asks the load again. A
part SHALL copy at most 256 KiB, also of a 2 MiB page. The check of the page
records and sections MAY be one part, and so MAY the upgrade of a file of
the previous version.

#### Scenario: Cells between the parts of a large load
- **WHEN** a file with 4 KiB and 2 MiB pages is read with no time given to each turn
- **THEN** each turn copies at most 256 KiB, and the cell then loaded exports the same file

### Requirement: Loads out of reach until whole
No byte of a load's file SHALL be read before the checksum of all of it is
right. Nothing of the load SHALL be in reach of a cell or of another request
before every page is whole.

#### Scenario: Wrong last byte
- **WHEN** the last byte of a file is not the one sent
- **THEN** the load is refused for its checksum, and the memory cells may take is what it was before the load

### Requirement: Memory of a load
A load SHALL hold at most the size of its file, 3 MiB, and what its page
records and sections take as they are copied and checked. A diff and a file
of the previous version MAY hold a second copy. A load SHALL take no memory
that is set aside for cells with a limit. One that memory cannot hold, at its
start or later, SHALL be refused and end no cell.

#### Scenario: Memory runs out half way
- **WHEN** cells take the free memory while the pages of a load move
- **THEN** the load is refused for memory, no cell ends, and once those cells end the free memory is what it was

### Requirement: Loads that end early
A load that ends early for any reason SHALL give back all it held, in parts,
before its reply is sent and before the next transfer starts.

#### Scenario: Let go at any part
- **WHEN** a load is cut after any number of its parts
- **THEN** every frame and piece it held comes back

### Requirement: Limit of a loaded cell
A loaded cell SHALL count against its memory limit as it would if its file
had been read whole.

#### Scenario: One page short
- **WHEN** a file is loaded under a parent and resumed with a memory limit one page below what its pages and tables take, and again with exactly that
- **THEN** both do what they do for the same file read whole

### Requirement: Transfer rate measured
`cargo xtask bench` SHALL report the rate of a whole `save` and a whole
`load` of an agent with 32 MiB of state, as the host times them, as
`cell.save_mib_s` and `cell.load_mib_s`.

#### Scenario: Both rates in a run
- **WHEN** `cargo xtask bench` runs on a VMM where the control kernel has a network card
- **THEN** its results hold `cell.save_mib_s` and `cell.load_mib_s`, higher being better
