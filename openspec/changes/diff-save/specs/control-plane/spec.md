## ADDED Requirements

### Requirement: Diff save
`rhizo save --track <id> <file>` SHALL save as `rhizo save` does and
start tracking the cell's pages. `rhizo save --since <base> <id> <file>`
SHALL send `base`'s export id and write the kernel's diff naming `base`
by its BLAKE2b-512 digest; a refused base SHALL write no file and say to
save whole.

#### Scenario: Save, change, diff
- **WHEN** the `control` test step saves a suspended cell with `--track`, resumes it, makes it write, suspends it and saves it with `--since`
- **THEN** the diff is smaller than the first file and names it by digest

### Requirement: Diff load
`rhizo load` of a diff SHALL rebuild the whole file from the base files
in `--base` or the diff's directory, following a chain of diffs, and
SHALL refuse a diff whose base it cannot find.

#### Scenario: Load a diff
- **WHEN** the cell saved as a diff is killed and the diff loaded
- **THEN** the loaded cell answers as the killed one would have

#### Scenario: Missing base
- **WHEN** a diff is loaded with no file of its base's digest in reach
- **THEN** `rhizo load` refuses it, naming the digest, and sends nothing
