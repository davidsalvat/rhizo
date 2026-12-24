## MODIFIED Requirements

### Requirement: Scoped host access
`rhizo scope N --socket PATH` SHALL serve on PATH requests limited to
`N`'s subtree: the kernel SHALL refuse any whose target is outside it,
that moves a cell out of it, or that widens a policy or a limit. A cell
loaded suspended under a parent in the subtree SHALL count as inside it
before it resumes, and still after a resume whose placement is refused,
which SHALL NOT leave it running outside that parent.

#### Scenario: Out of scope
- **WHEN** a client of a socket scoped to cell 3 kills cell 3's child, then asks to kill cell 9 of another domain
- **THEN** the first succeeds and the second is refused, and cell 9 runs on

#### Scenario: A loaded cell before it resumes
- **WHEN** a client of a socket scoped to cell 3 with `--save` loads a suspended cell under cell 3
- **THEN** it can list, save, resume and kill it, and a client of a socket scoped to another cell is refused each

#### Scenario: A loaded cell whose placement is refused
- **WHEN** a client of a socket scoped to cell 3 loads a cell under cell 3 with more memory than cell 3 may give, and resumes it
- **THEN** the resume is refused, and the same client still lists the cell, suspended, and kills it

### Requirement: Saved and loaded files in the audit log
`rhizo save` and `rhizo load` SHALL append a record to the audit log, chained
as the others, with the cells saved or made, the file's path and its
BLAKE2b-512. `rhizo save` SHALL write nothing of the file before its record
is in the log. Both records SHALL name the CRC-32C of the bytes that crossed.

#### Scenario: A file saved and loaded
- **WHEN** a cell is saved as a diff, and the file is copied elsewhere and loaded
- **THEN** `rhizo audit tail` shows a `saved` and a `loaded` record with the same digest, each naming its cell and its file

#### Scenario: A diff
- **WHEN** a cell is saved as a diff, which `rhizo` completes with its base's digest
- **THEN** the kernel's record and `rhizo`'s name the same CRC-32C, that of the bytes that crossed

### Requirement: Protocol versions on both sides
The kernel's hello SHALL name its protocol version. `rhizo` SHALL speak
the current version and the one before it, and SHALL refuse a kernel of
any other version with a message naming both versions and how to
upgrade (save the cells, `rhizo down`, `rhizo up` with the new kernel,
`rhizo snapshot upgrade`, load). `rhizo down` SHALL end a VM whose kernel
speaks any version.

#### Scenario: Old kernel
- **WHEN** `rhizo` meets a kernel two protocol versions older
- **THEN** it talks to no cell and prints both versions and the upgrade steps, and `rhizo down` ends that VM

### Requirement: A model endpoint is opened for its cell
`rhizo` SHALL open the endpoint of `--egress model --llm` for the cell it is
given to, not for the VM.

#### Scenario: The floor is unchanged
- **WHEN** `rhizo run --egress model --llm URL` starts a cell
- **THEN** no `floor` audit record is written, and the cell's `policy` in `rhizo ps --tree` shows the opening

#### Scenario: A kernel of the version before
- **WHEN** `rhizo run --egress model --llm URL` starts a cell on a kernel of the previous protocol version
- **THEN** the endpoint is opened for that cell alone, as on a kernel of the current one

#### Scenario: A parent without the opening
- **WHEN** `rhizo run --parent N --egress model --llm URL` names a parent whose policy does not open the endpoint
- **THEN** it is refused, and no cell is made

## ADDED Requirements

### Requirement: The save right of a scope
Unless its scope was started with `--save`, the kernel SHALL refuse a scoped
client every request that sends a cell's memory or files to the host, and
audit the refusal. `rhizo scope` without `--save` SHALL refuse to start on a
kernel that cannot check this. The client SHALL still get what the cells of
its subtree print.

#### Scenario: A scope without the save right
- **WHEN** a client of a scope started without `--save` suspends a cell of its subtree and asks to save it, in each way, then freezes another into a template and asks to save that
- **THEN** each save is refused and audited as a scope denial, no byte leaves the kernel, and the client still resumes the cell and reads its output

#### Scenario: A scope on an older kernel
- **WHEN** `rhizo scope 3 --socket PATH` meets a kernel of the protocol version before the save right
- **THEN** it does not start, and says that the client could save

### Requirement: The kernel's record of a save
The kernel SHALL record each save before it connects to send it, whoever asked
for it: the kind of save, the cell, the size and CRC-32C of the bytes, their
destination and the client's scope. If the transfer fails, it SHALL record
that and how many bytes may have left. The record of a load's cells SHALL name
the size and CRC-32C of the bytes loaded.

#### Scenario: A save without `rhizo save`
- **WHEN** a client that speaks the control protocol itself saves a cell, through a scope with `--save`
- **THEN** the audit log has the kernel's record of it, with the size and CRC-32C of the bytes the client got and the scope's cell

#### Scenario: A save cut halfway
- **WHEN** the listener closes after some of the bytes of a save
- **THEN** the log has the save's record, then one that says it was cut and at most how many bytes left

### Requirement: No save goes unrecorded
If the record of a save cannot be kept or does not leave the VM within a
second, the kernel SHALL refuse the save and send none of it. Until a record
leaves again it SHALL wait 10 ms at most for each save. A record has left once
the host's side of the channel has taken it; the server that writes the log may
not have read it yet, and one that dies then loses it. `rhizo scope`
SHALL give its client no byte of a save whose record is not in the audit log.

#### Scenario: The host's disk is full
- **WHEN** a client of a scope with `--save` saves a cell and the host cannot append the kernel's record to the audit log
- **THEN** the client gets no byte, and the save fails because the audit log did not take the record

#### Scenario: Nobody reads the audit records
- **WHEN** the host stops reading the control channel, its queue is full, and a save is asked
- **THEN** the save is refused because the audit log is full and no byte of it leaves; once the host reads again the client gets the refusal, and the same save succeeds

#### Scenario: The host's server ends during a save
- **WHEN** the control connection ends while the kernel waits for a save's record to leave
- **THEN** the save is refused, no byte of it leaves, and the kernel answers the next connection
