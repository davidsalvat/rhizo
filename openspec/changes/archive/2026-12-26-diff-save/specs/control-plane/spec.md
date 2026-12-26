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
in `--base` or the diff's directory, following a chain of diffs, using
a file as a base only once its digest is checked to be the one named,
and SHALL refuse, naming the digest, a diff whose base it cannot find
and a chain that names a base twice.

#### Scenario: Load a diff
- **WHEN** the cell saved as a diff is killed and the diff loaded
- **THEN** the loaded cell answers as the killed one would have

#### Scenario: Missing base
- **WHEN** a diff is loaded with no file of its base's digest in reach
- **THEN** `rhizo load` refuses it, naming the digest, and sends nothing

#### Scenario: A chain that loops
- **WHEN** the bases a chain of diffs names lead back to a base already named
- **THEN** `rhizo load` refuses it, naming that digest, and sends nothing

### Requirement: Save flags
`save` SHALL carry its flags (tracked, diff) after a tree flag of 0,
written only when one is set, and the base's export id only with the
diff flag; a tracked save's reply SHALL carry the export id after its
bytes. A diff save naming a base other than the cell's last tracked
save SHALL be refused with its own error code.

#### Scenario: One encoding of each save
- **WHEN** a tracked save, a diff save and a tracked diff save are encoded, and frames with no flag set, an unknown flag, a missing export id or an export id without the diff flag are decoded
- **THEN** each save round-trips through one encoding, a plain `save` keeps the bytes it had without flags, and each malformed frame is refused

## MODIFIED Requirements

### Requirement: CPU profile at run
`rhizo run --cpu-profile host|baseline` SHALL start the cell with that
CPU profile (default `host`), carried as an optional trailing field of
`run` that takes a byte only when the profile is not `host`. A profile
the kernel cannot keep SHALL be refused with the reason, and no cell
made.

#### Scenario: Run with the baseline profile
- **WHEN** `rhizo run --cpu-profile baseline hello` runs on a host that can keep it
- **THEN** the cell runs with the `baseline` profile and prints as without it

#### Scenario: Older protocol
- **WHEN** a `run` with the `host` profile and one with the `baseline` profile are encoded
- **THEN** the first has the bytes a `run` had before the field existed, and the second one byte more
