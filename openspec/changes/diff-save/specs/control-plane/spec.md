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

### Requirement: Save flags in protocol 7
Control protocol version 7 SHALL carry `save`'s flags (tracked, diff)
after a tree flag of 0, written only when one is set, and the base's
export id only with the diff flag; a tracked save's reply SHALL carry
the export id after its bytes. A diff save naming a base other than the
cell's last tracked save SHALL be refused with its own error code.

#### Scenario: Version 6 cannot say a tracked save
- **WHEN** a tracked or diff save is encoded for protocol version 6
- **THEN** encoding fails with a version error, and a plain `save` has the bytes it had before

### Requirement: Host protocol versions 6 and 7
The host SHALL speak control protocol versions 6 and 7 only. Version 6
SHALL write a tracked save's reply without its export id, and a frame
of version 5 SHALL be refused with a version error whatever its kind.

#### Scenario: Version 5 is no longer spoken
- **WHEN** the host reads a request or reply frame of protocol version 5
- **THEN** it is refused with a version error

## MODIFIED Requirements

### Requirement: CPU profile at run
`rhizo run --cpu-profile host|baseline` SHALL start the cell with that
CPU profile (default `host`), carried as an optional trailing field of
`run` in control protocol version 6 that takes no byte when it is
`host`. Versions 6 and 7 SHALL write it alike; version 5 is no longer
spoken, so nothing is encoded for it. A profile the kernel cannot keep
SHALL be refused with the reason, and no cell made.

#### Scenario: Run with the baseline profile
- **WHEN** `rhizo run --cpu-profile baseline hello` runs on a host that can keep it
- **THEN** the cell runs with the `baseline` profile and prints as without it

#### Scenario: Older protocol
- **WHEN** a `run` with the `baseline` profile is encoded for protocol version 6
- **THEN** it has the bytes it has in version 7, and a `run` with the `host` profile has the bytes it had before
