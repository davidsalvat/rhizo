# control-plane

## ADDED Requirements

### Requirement: Paths of shared directories in a save with views
`rhizo save --with-views` SHALL be refused for a cell that receives a live
view in a directory whose path is longer than `getcwd` gives (spec
`linux-abi`), naming the cell and that reason. The cell's suspend, resume,
fork and plain save SHALL NOT depend on that path.

#### Scenario: A shared directory whose path is too long
- **WHEN** a cell receives a live view in a directory whose path takes more than 4,096 bytes, and is suspended and saved with `--with-views`
- **THEN** the save is refused, naming the cell and that the path of a directory shared with it is too long, while a plain save and a resume of it go on as for any other

### Requirement: Budgets from the start
A `run` request SHALL carry the cell's own network budget and deadline, which
the cell SHALL have before its first instruction. If the kernel refuses them,
no cell of that request SHALL run. `rhizo run --net-rate` and `--deadline`
SHALL ask so, but of a kernel of the version before.

#### Scenario: A program that ends at once
- **WHEN** a program runs with `--deadline 1h`, starts a child to be promoted at its end, and ends at once
- **THEN** the child has that deadline

#### Scenario: More than its parent has
- **WHEN** a run under a cell with a network budget of 1 MiB a second asks for one of 2 MiB
- **THEN** it is refused, and leaves no cell

## MODIFIED Requirements

### Requirement: State after down
After `rhizo down` the state directory SHALL hold only `console.log`, the
last VM's console, and what outlives every VM: `audit/`, the audit log;
`images/`, the images the operator let run; `requests/`, the lockfiles taken;
and `proxy/`, the package proxy's log and cache. `rhizo up` SHALL first remove
what an earlier server left there but those.

#### Scenario: Down
- **WHEN** the `control` test step runs `rhizo down`
- **THEN** the state directory holds only `console.log` and, of what outlives a VM, the directories the step used
