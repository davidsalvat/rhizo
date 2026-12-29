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
