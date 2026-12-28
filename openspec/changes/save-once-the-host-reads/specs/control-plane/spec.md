## MODIFIED Requirements

### Requirement: No save goes unrecorded
If the record of a save cannot be kept or does not leave the VM within a
second, the kernel SHALL refuse the save and send none of it. While the host
has taken nothing since, it SHALL wait 10 ms at most for each save. A record has left once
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
