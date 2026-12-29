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
