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

### Requirement: Transfer rate measured
`cargo xtask bench` SHALL report the rate of a whole `save` and a whole
`load` of an agent with 32 MiB of state, as the host times them, as
`cell.save_mib_s` and `cell.load_mib_s`.

#### Scenario: Both rates in a run
- **WHEN** `cargo xtask bench` runs on a VMM where the control kernel has a network card
- **THEN** its results hold `cell.save_mib_s` and `cell.load_mib_s`, higher being better
